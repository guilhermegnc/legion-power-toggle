// Integração com o `llt` (Legion Toolkit CLI) pra ler/alterar o modo de energia.
// Executa tudo de forma invisível (sem janela de console piscando).
//
// A troca é sempre CONFIRMADA depois do `feature set`: o llt precisa que a GUI do Legion
// Toolkit esteja rodando, e quando ela não está o comando falha silenciosamente. Por isso
// cada troca é validada com um `feature get` na sequência; se não confirmar, o app tenta
// "ressuscitar" o LLT (abrindo a GUI) e refaz a tentativa uma única vez antes de desistir
// e reportar erro de verdade (em vez de mostrar o toast do modo errado).

use std::collections::VecDeque;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, FILE_FLAG_OVERLAPPED, OPEN_EXISTING, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Diagnostics::ToolHelp::*;
use windows_sys::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows_sys::Win32::System::Pipes::{
    CreatePipe, PeekNamedPipe, SetNamedPipeHandleState, TransactNamedPipe, WaitNamedPipeW, PIPE_READMODE_MESSAGE,
};
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, PostMessageW, SM_SHUTTINGDOWN, SW_HIDE, SW_SHOWNORMAL,
};

use crate::util::wide;

/// Caminho padrão da GUI do Legion Toolkit (pode ser sobrescrito por `llt_gui_path` no
/// config.txt, pra instalações fora do Program Files).
pub const CAMINHO_GUI_LLT_PADRAO: &str =
    r"C:\Program Files\LenovoLegionToolkit\Lenovo Legion Toolkit.exe";

/// Nome do processo da GUI — usado pra detectar se o LLT está no ar antes de tentar abri-lo
/// (evita abrir uma segunda janela quando ele já está minimizado na bandeja).
const NOME_PROCESSO_LLT: &str = "lenovo legion toolkit.exe";

/// Janela total de espera pelo LLT subir após a ressuscitação (com polling) — a GUI leva
/// ~5-6s pra atender o CLI num cold start, então damos folga.
const ESPERA_LLT_INICIAR_MS: u64 = 20_000;
/// Espera curta pra quando o processo já existe mas o CLI ainda falhou (ex.: LLT ainda
/// inicializando, ou num estado meio zumbi).
const ESPERA_LLT_QUE_JA_ESTAVA_RODANDO_MS: u64 = 1200;
/// Intervalo entre duas sondagens do CLI enquanto esperamos o LLT ficar pronto.
const INTERVALO_POLL_LLT_MS: u64 = 250;
const RESERVA_APOS: Duration = Duration::from_secs(8);
/// Limite de cada comando externo; passou disso, o processo é encerrado.
const LIMITE_COMANDO: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Modo {
    Quiet,
    Balance,
    Performance,
}

impl Modo {
    pub fn arg_llt(self) -> &'static str {
        match self {
            Modo::Quiet => "quiet",
            Modo::Balance => "balance",
            Modo::Performance => "performance",
        }
    }

    pub fn nome_exibicao(self) -> &'static str {
        match self {
            Modo::Quiet => "Silencioso",
            Modo::Balance => "Equilibrado",
            Modo::Performance => "Desempenho",
        }
    }

    pub fn proximo(self) -> Modo {
        match self {
            Modo::Quiet => Modo::Balance,
            Modo::Balance => Modo::Performance,
            Modo::Performance => Modo::Quiet,
        }
    }

    /// Cor de destaque de cada modo (R,G,B) — usada no toast e no ícone da bandeja.
    pub fn cor_destaque(self) -> (u8, u8, u8) {
        match self {
            Modo::Quiet => (90, 200, 250),      // azul (iOS system blue)
            Modo::Balance => (52, 199, 89),     // verde (iOS system green)
            Modo::Performance => (255, 159, 10), // laranja (iOS system orange)
        }
    }
}

// Cache em memória do último modo conhecido, pra bandeja/menu não precisar
// chamar o `llt` toda hora (evita flicker e latência na UI).
static MODO_CACHE: AtomicU8 = AtomicU8::new(1); // começa em "Balance" por padrão

fn modo_para_u8(m: Modo) -> u8 {
    match m {
        Modo::Quiet => 0,
        Modo::Balance => 1,
        Modo::Performance => 2,
    }
}

fn u8_para_modo(v: u8) -> Modo {
    match v {
        0 => Modo::Quiet,
        2 => Modo::Performance,
        _ => Modo::Balance,
    }
}

pub fn modo_atual_cache() -> Modo {
    u8_para_modo(MODO_CACHE.load(Ordering::Relaxed))
}

fn set_cache(m: Modo) {
    MODO_CACHE.store(modo_para_u8(m), Ordering::Relaxed);
}

/// Lê o modo atual consultando o `llt` de fato. Devolve None quando a saída não é
/// reconhecível (CLI não abriu, LLT fora do ar, mensagem de erro...).
/// `reserva`: permite cair no llt.exe se o canal direto não responder. Com o Toolkit
/// fechado o llt.exe só perderia uns 2 s tentando conectar, então ele nem é chamado.
fn tentar_ler_modo_real(llt_path: &str, reserva: bool) -> Option<Modo> {
    // Caminho rápido: pergunta direto ao Toolkit. O llt.exe fica de reserva.
    if let Some(m) = enviar_ao_toolkit(PEDIDO_LER).and_then(|r| parse_modo_resposta(&r)) {
        return Some(m);
    }
    if !reserva || !llt_esta_rodando() {
        return None;
    }
    let saida = executar_invisivel(llt_path, "feature get power-mode");
    parse_modo_saida(&saida)
}

// O llt.exe só envia um JSON ao Toolkit por este named pipe. Falar direto evita iniciar um
// processo .NET a cada chamada. Protocolo interno do Toolkit: pode mudar numa atualização.
const PIPE_TOOLKIT: &str = r"\\.\pipe\LenovoLegionToolkit-IPC-0";
/// Operation 4 = GetFeatureValue, 5 = SetFeatureValue.
const PEDIDO_LER: &str = r#"{"Operation":4,"Name":"power-mode"}"#;

fn pedido_gravar(modo: Modo) -> String {
    format!(r#"{{"Operation":5,"Name":"power-mode","Value":"{}"}}"#, modo.arg_llt())
}

/// Modo contido numa resposta `{"Success":true,"Message":"..."}`.
fn parse_modo_resposta(resposta: &str) -> Option<Modo> {
    if !resposta.contains(r#""Success":true"#) {
        return None;
    }
    let valor = resposta.split(r#""Message":""#).nth(1)?.split('"').next()?;
    parse_modo_saida(valor)
}

/// Envia uma mensagem ao Toolkit e devolve a resposta. `None` se o pipe não existe, está
/// ocupado demais ou não respondeu dentro do limite.
fn enviar_ao_toolkit(pedido: &str) -> Option<String> {
    unsafe {
        let nome = wide(PIPE_TOOLKIT);
        let mut pipe = INVALID_HANDLE_VALUE;
        // O Toolkit atende um cliente por vez: se estiver ocupado, espera e tenta de novo.
        for _ in 0..3 {
            pipe = CreateFileW(
                nome.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                null(),
                OPEN_EXISTING,
                // SQOS: quem estiver do outro lado não pode agir em nosso nome.
                FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                0,
            );
            if pipe != INVALID_HANDLE_VALUE || GetLastError() != ERROR_PIPE_BUSY {
                break;
            }
            WaitNamedPipeW(nome.as_ptr(), 500);
        }
        if pipe == INVALID_HANDLE_VALUE {
            return None;
        }

        let resposta = transacionar(pipe, pedido.as_bytes());
        CloseHandle(pipe);
        resposta
    }
}

/// Grava o pedido e lê a resposta numa operação só, com tempo limite.
unsafe fn transacionar(pipe: HANDLE, pedido: &[u8]) -> Option<String> {
    let modo = PIPE_READMODE_MESSAGE;
    if SetNamedPipeHandleState(pipe, &modo, null(), null()) == 0 {
        return None;
    }
    let evento = CreateEventW(null(), 1, 0, null());
    if evento == 0 {
        return None;
    }
    let mut ov: OVERLAPPED = std::mem::zeroed();
    ov.hEvent = evento;
    let mut buffer = [0u8; 4096];
    let mut lidos = 0u32;

    let ok = TransactNamedPipe(
        pipe,
        pedido.as_ptr() as *const _,
        pedido.len() as u32,
        buffer.as_mut_ptr() as *mut _,
        buffer.len() as u32,
        &mut lidos,
        &mut ov,
    );
    let mut completo = ok != 0;
    if !completo && GetLastError() == ERROR_IO_PENDING {
        if WaitForSingleObject(evento, LIMITE_COMANDO.as_millis() as u32) != WAIT_OBJECT_0 {
            CancelIoEx(pipe, &ov);
        }
        // Espera a operação terminar (ou o cancelamento) antes de liberar o buffer.
        completo = GetOverlappedResult(pipe, &ov, &mut lidos, 1) != 0;
    }
    CloseHandle(evento);

    completo.then(|| String::from_utf8_lossy(&buffer[..lidos as usize]).into_owned())
}

/// Interpreta a saída do `feature get power-mode` — é a confirmação real de uma troca,
/// então saída não reconhecida significa falha, não "Balance".
fn parse_modo_saida(saida: &str) -> Option<Modo> {
    let s = saida.to_lowercase();
    if s.contains("quiet") {
        Some(Modo::Quiet)
    } else if s.contains("performance") {
        Some(Modo::Performance)
    } else if s.contains("balance") {
        Some(Modo::Balance)
    } else {
        None
    }
}

/// Consulta o `llt` pelo modo real e atualiza o cache — chamada uma vez na
/// inicialização, já que o cache começa com um valor padrão ("Balance") que não
/// necessariamente reflete o modo em que o notebook realmente ligou.
/// Se o LLT estiver fechado, tenta reabri-lo antes de confirmar a leitura.
pub fn sincronizar_cache_inicial(llt_path: &str, gui_path: &str) {
    if let Some(m) = tentar_ler_modo_real(llt_path, true) {
        set_cache(m);
        return;
    }
    ressuscitar_llt_se_preciso(gui_path);
    if aguardar_llt_pronto(llt_path, ESPERA_LLT_INICIAR_MS) {
        if let Some(m) = tentar_ler_modo_real(llt_path, true) {
            set_cache(m);
        }
    }
    // Se mesmo assim não deu, o cache fica no padrão e a próxima troca do usuário
    // mostrará o toast de erro de verdade — sem ressuscitar duas vezes no boot.
}

/// Atualiza o cache com o modo real, SEM tentar ressuscitar o LLT — usado depois de uma
/// falha, pra bandeja voltar a mostrar o modo verdadeiro em vez do que tentamos definir.
pub fn ressincronizar_cache(llt_path: &str) {
    if let Some(m) = tentar_ler_modo_real(llt_path, true) {
        set_cache(m);
    }
}

/// Caminho efetivo do executável da GUI do LLT: o configurado no config.txt, ou o padrão
/// do Program Files.
pub fn resolver_gui_path(configurado: &str) -> String {
    if configurado.trim().is_empty() {
        CAMINHO_GUI_LLT_PADRAO.to_string()
    } else {
        configurado.trim().to_string()
    }
}

/// Erro de troca de modo, depois de já ter tentado ressuscitar o LLT.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ErroTroca {
    /// O CLI não devolveu um modo reconhecível (LLT fora do ar, sem permissão, etc).
    LltSemResposta,
    /// O CLI respondeu, mas a leitura de confirmação não bateu com o modo pedido.
    ModoNaoConfirmado,
}

impl ErroTroca {
    /// (título, subtítulo) do toast de erro mostrado ao usuário.
    pub fn mensagens(self) -> (&'static str, &'static str) {
        match self {
            ErroTroca::LltSemResposta => (
                "Legion Toolkit não respondeu",
                "Verifique se ele está instalado e tente de novo",
            ),
            ErroTroca::ModoNaoConfirmado => (
                "Falha ao trocar o modo de energia",
                "O modo atual continua ativo",
            ),
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Trabalhador: toda conversa com o `llt` roda numa thread própria, pra bandeja e atalho
// nunca travarem. A janela principal é avisada por mensagem.
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
pub enum Pedido {
    Sincronizar,
    Alternar,
    Definir(Modo),
    /// Pedido do vigia: o Toolkit fechou, reabrir em segundo plano.
    Reabrir,
}

/// Valores de `wparam` na mensagem enviada à janela.
pub const AVISO_MODO: usize = 0; // mostrar o toast do modo em `lparam`
pub const AVISO_ERRO: usize = 1; // toast de erro (`lparam` = código do erro)
pub const AVISO_BANDEJA: usize = 2; // só atualizar o ícone
pub const AVISO_ABRINDO: usize = 3; // o Toolkit está fechado e vai ser aberto

struct Envio {
    pedido: Pedido,
    llt: String,
    gui: String,
}

static FILA: OnceLock<Sender<Envio>> = OnceLock::new();

pub fn modo_de_codigo(v: isize) -> Modo {
    u8_para_modo(v as u8)
}

pub fn erro_de_codigo(v: isize) -> ErroTroca {
    if v == 0 {
        ErroTroca::LltSemResposta
    } else {
        ErroTroca::ModoNaoConfirmado
    }
}

pub fn iniciar_trabalhador(hwnd: HWND, mensagem: u32) {
    let (envia, recebe) = channel();
    if FILA.set(envia).is_err() {
        return;
    }
    std::thread::spawn(move || {
        // O ShellExecute (usado pra reabrir o LLT) espera COM inicializado na thread.
        unsafe { CoInitializeEx(null(), COINIT_APARTMENTTHREADED as _) };
        trabalhar(recebe, |aviso, valor| unsafe {
            PostMessageW(hwnd, mensagem, aviso, valor);
        });
    });
}

// ---------------------------------------------------------------------------------------------
// Vigia: dorme no próprio processo do Toolkit e pede pra reabri-lo se ele fechar.
// ---------------------------------------------------------------------------------------------

static VIGIAR: AtomicBool = AtomicBool::new(true);
/// Se cair em sequência, para de insistir: no máximo tantas reaberturas por janela.
const MAX_REABERTURAS: usize = 3;
const JANELA_REABERTURAS: Duration = Duration::from_secs(600);

pub fn definir_vigia(ativo: bool) {
    VIGIAR.store(ativo, Ordering::Relaxed);
}

pub fn iniciar_vigia(llt: String, gui: String) {
    std::thread::spawn(move || {
        let mut reaberturas: Vec<Instant> = Vec::new();
        loop {
            let Some(pid) = pid_do_llt() else {
                std::thread::sleep(Duration::from_secs(10));
                continue;
            };
            esperar_fechar(pid);
            // Tempo pro desligamento do Windows (ou um reinício do próprio Toolkit) aparecer.
            std::thread::sleep(Duration::from_secs(3));
            let desligando = unsafe { GetSystemMetrics(SM_SHUTTINGDOWN) } != 0;
            if desligando || !VIGIAR.load(Ordering::Relaxed) || llt_esta_rodando() {
                continue;
            }
            reaberturas.retain(|t| t.elapsed() < JANELA_REABERTURAS);
            if reaberturas.len() < MAX_REABERTURAS {
                reaberturas.push(Instant::now());
                pedir(Pedido::Reabrir, llt.clone(), gui.clone());
            }
        }
    });
}

/// Bloqueia até o processo encerrar, sem gastar CPU.
fn esperar_fechar(pid: u32) {
    unsafe {
        let processo = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if processo != 0 {
            let esperou = WaitForSingleObject(processo, INFINITE) == WAIT_OBJECT_0;
            CloseHandle(processo);
            if esperou {
                return;
            }
        }
    }
    // Sem permissão pra esperar pelo processo (ele é elevado): confere de tempos em tempos.
    while pid_do_llt() == Some(pid) {
        std::thread::sleep(Duration::from_secs(10));
    }
}

pub fn pedir(pedido: Pedido, llt: String, gui: String) {
    if let Some(fila) = FILA.get() {
        let _ = fila.send(Envio { pedido, llt, gui });
    }
}

fn trabalhar(fila: Receiver<Envio>, avisar: impl Fn(usize, isize)) {
    let mut espera: VecDeque<Envio> = VecDeque::new();
    loop {
        let envio = match espera.pop_front() {
            Some(e) => e,
            None => match fila.recv() {
                Ok(e) => e,
                Err(_) => return,
            },
        };
        let (llt, gui) = (envio.llt.as_str(), envio.gui.as_str());

        // Toolkit fechado: avisa na hora que o atalho funcionou.
        let aberto = llt_esta_rodando();
        if !aberto && matches!(envio.pedido, Pedido::Alternar | Pedido::Definir(_)) {
            avisar(AVISO_ABRINDO, 0);
        }

        let (antes, alvo) = match envio.pedido {
            Pedido::Reabrir => {
                if !aberto {
                    sincronizar_cache_inicial(llt, gui);
                    avisar(AVISO_BANDEJA, 0);
                }
                continue;
            }
            Pedido::Sincronizar => {
                sincronizar_cache_inicial(llt, gui);
                avisar(AVISO_BANDEJA, 0);
                continue;
            }
            // Escolha direta: não precisa ler antes, o toast sai na hora.
            Pedido::Definir(modo) => (modo_atual_cache(), modo),
            Pedido::Alternar => {
                let Some(atual) = ler_ou_reabrir(llt, gui) else {
                    avisar(AVISO_ERRO, ErroTroca::LltSemResposta as isize);
                    continue;
                };
                // Toques que chegaram enquanto líamos viram um salto só.
                espera.extend(fila.try_iter());
                let mut toques = 1;
                while matches!(espera.front(), Some(e) if matches!(e.pedido, Pedido::Alternar)) {
                    espera.pop_front();
                    toques += 1;
                }
                (atual, (0..toques % 3).fold(atual, |m, _| m.proximo()))
            }
        };

        // Aviso imediato; a confirmação vem em seguida e, se falhar, o toast de erro substitui.
        // Com o Toolkit fechado, o toast do modo só sai depois de a troca acontecer.
        set_cache(alvo);
        if aberto {
            avisar(AVISO_MODO, modo_para_u8(alvo) as isize);
        }
        if matches!(envio.pedido, Pedido::Alternar) && alvo == antes && aberto {
            continue; // três toques: voltou pro mesmo modo, nada a gravar
        }

        match confirmar_troca(llt, gui, alvo) {
            Ok(()) if !aberto => avisar(AVISO_MODO, modo_para_u8(alvo) as isize),
            Ok(()) => {}
            Err(erro) => {
                set_cache(antes);
                ressincronizar_cache(llt);
                avisar(AVISO_ERRO, erro as isize);
            }
        }
    }
}

fn ler_ou_reabrir(llt_path: &str, gui_path: &str) -> Option<Modo> {
    if let Some(m) = tentar_ler_modo_real(llt_path, true) {
        return Some(m);
    }
    ressuscitar_llt_se_preciso(gui_path);
    if !aguardar_llt_pronto(llt_path, ESPERA_LLT_INICIAR_MS) {
        return None;
    }
    tentar_ler_modo_real(llt_path, true)
}

/// Grava o modo e confirma lendo de volta, reabrindo o LLT e tentando mais uma vez se preciso.
fn confirmar_troca(llt_path: &str, gui_path: &str, modo: Modo) -> Result<(), ErroTroca> {
    if tentar_definir_e_confirmar(llt_path, modo).is_ok() {
        return Ok(());
    }
    ressuscitar_llt_se_preciso(gui_path);
    if !aguardar_llt_pronto(llt_path, ESPERA_LLT_INICIAR_MS) {
        return Err(ErroTroca::LltSemResposta);
    }
    tentar_definir_e_confirmar(llt_path, modo)
}

/// Consulta o `llt` em intervalos até responder (ou estourar o timeout). Necessário porque
/// após `schtasks /run` a GUI do LLT leva ~5-6s pra subir o backend que atende o CLI — uma
/// espera fixa curta retentaria cedo demais e reportaria erro falso.
fn aguardar_llt_pronto(llt_path: &str, timeout_ms: u64) -> bool {
    let inicio = std::time::Instant::now();
    loop {
        // Enquanto abre, sonda só o canal direto; o llt.exe entra se estiver demorando.
        if tentar_ler_modo_real(llt_path, inicio.elapsed() >= RESERVA_APOS).is_some() {
            return true;
        }
        if inicio.elapsed() >= std::time::Duration::from_millis(timeout_ms) {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(INTERVALO_POLL_LLT_MS));
    }
}

fn tentar_definir_e_confirmar(llt_path: &str, modo: Modo) -> Result<(), ErroTroca> {
    // Uma resposta (mesmo de recusa) já basta; sem resposta, tenta pelo llt.exe.
    if enviar_ao_toolkit(&pedido_gravar(modo)).is_none() && llt_esta_rodando() {
        let cmd = format!("feature set power-mode {}", modo.arg_llt());
        executar_invisivel(llt_path, &cmd);
    }
    // Não confiamos na saída/exit code do `set`: confirmação real é ler de volta.
    match tentar_ler_modo_real(llt_path, true) {
        None => Err(ErroTroca::LltSemResposta),
        Some(m) if m == modo => Ok(()),
        Some(_) => Err(ErroTroca::ModoNaoConfirmado),
    }
}

/// Reabre a GUI do Legion Toolkit se ela não estiver rodando.
/// Se o processo já existe mas o CLI falhou, só dá um tempinho (pode estar no meio do boot
/// dele, ex.: logo após o logon do Windows).
fn ressuscitar_llt_se_preciso(gui_path: &str) {
    if llt_esta_rodando() {
        std::thread::sleep(std::time::Duration::from_millis(
            ESPERA_LLT_QUE_JA_ESTAVA_RODANDO_MS,
        ));
    } else {
        // Sem pausa fixa: quem chama já fica sondando até o LLT responder.
        iniciar_llt(gui_path);
    }
    // Se nem abrir conseguiu, a tentativa seguinte vai falhar e o erro sobe pro toast.
}

/// Verifica se a GUI do Legion Toolkit está rodando, listando os processos do sistema —
/// evita abrir uma segunda janela quando ele já está minimizado na bandeja.
fn llt_esta_rodando() -> bool {
    pid_do_llt().is_some()
}

fn pid_do_llt() -> Option<u32> {
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut pe: PROCESSENTRY32W = std::mem::zeroed();
        pe.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut pid = None;
        let mut tem_proximo = Process32FirstW(snap, &mut pe);
        while tem_proximo != 0 {
            let fim = pe
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(pe.szExeFile.len());
            let nome = String::from_utf16_lossy(&pe.szExeFile[..fim]).to_lowercase();
            if nome == NOME_PROCESSO_LLT {
                pid = Some(pe.th32ProcessID);
                break;
            }
            tem_proximo = Process32NextW(snap, &mut pe);
        }
        CloseHandle(snap);
        pid
    }
}

/// Abre a GUI do Legion Toolkit quando uma troca falha por ela não estar rodando.
///
/// A GUI pede elevação no manifesto do exe, então um CreateProcess sem admin falha com
/// 740 (ERROR_ELEVATION_REQUIRED). Estratégia: primeiro tenta disparar a tarefa agendada
/// de autostart do próprio LLT ("LenovoLegionToolkit_Autorun_...") via `schtasks /run` —
/// sobe o LLT elevado e sem popup de UAC; se ela não existir, cai pro ShellExecute "open",
/// que cuida da elevação com o UAC do Windows.
fn iniciar_llt(gui_path: &str) -> bool {
    if let Some(tarefa) = tarefa_autostart_llt() {
        executar_invisivel("schtasks", &format!("/run /tn \"{}\"", tarefa));
        return true;
    }
    shell_execute_open(gui_path)
}

/// Lê `schtasks /query` e devolve o nome da tarefa de autostart do LLT, se existir.
fn tarefa_autostart_llt() -> Option<String> {
    let saida = executar_invisivel("schtasks", "/query /fo csv /nh");
    parse_nome_tarefa_llt(&saida)
}

/// Extrai da saída CSV do `schtasks /query` o nome da tarefa de autostart do LLT
/// (o LLT cria "LenovoLegionToolkit_Autorun_<guid>" quando "iniciar com o Windows" está
/// ativo nas configurações dele).
fn parse_nome_tarefa_llt(csv: &str) -> Option<String> {
    csv.lines()
        .filter_map(|linha| linha.split(',').next()) // primeiro campo CSV: nome da tarefa
        .map(|campo| campo.trim().trim_matches('"').trim_start_matches('\\'))
        .find(|nome| nome.starts_with("LenovoLegionToolkit_Autorun"))
        .map(|nome| nome.to_string())
}

/// Último recurso pra abrir o LLT: ShellExecute "open" — o Windows dispara o popup de UAC
/// (o exe pede admin no manifesto e CreateProcess falharia silenciosamente com erro 740).
fn shell_execute_open(caminho: &str) -> bool {
    unsafe {
        let verbo = wide("open");
        let arquivo = wide(caminho);
        // ShellExecuteW devolve >32 em caso de sucesso; <=32 é código de erro.
        let r = ShellExecuteW(0, verbo.as_ptr(), arquivo.as_ptr(), null_mut(), null_mut(), SW_SHOWNORMAL);
        (r as isize) > 32
    }
}

/// Executa `<llt_path> <args>` escondido (sem janela) e retorna o stdout/stderr combinados,
/// já sem espaços/quebras de linha nas pontas.
fn executar_invisivel(llt_path: &str, args: &str) -> String {
    unsafe {
        let mut resultado = String::new();

        let mut sa: SECURITY_ATTRIBUTES = std::mem::zeroed();
        sa.nLength = std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32;
        sa.bInheritHandle = 1;
        sa.lpSecurityDescriptor = null_mut();

        let mut read_pipe: HANDLE = 0;
        let mut write_pipe: HANDLE = 0;
        if CreatePipe(&mut read_pipe, &mut write_pipe, &sa, 0) == 0 {
            return resultado;
        }

        let mut si: STARTUPINFOW = std::mem::zeroed();
        si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        si.hStdOutput = write_pipe;
        si.hStdError = write_pipe;
        si.dwFlags = STARTF_USESTDHANDLES | STARTF_USESHOWWINDOW;
        si.wShowWindow = SW_HIDE as u16;

        let mut pi: PROCESS_INFORMATION = std::mem::zeroed();

        let linha_comando = format!("\"{}\" {}", llt_path, args);
        let mut cmd_wide = wide(&linha_comando);

        let ok = CreateProcessW(
            null_mut(),
            cmd_wide.as_mut_ptr(),
            null_mut(),
            null_mut(),
            1,
            CREATE_NO_WINDOW,
            null_mut(),
            null_mut(),
            &si,
            &mut pi,
        );

        CloseHandle(write_pipe);

        if ok != 0 {
            let inicio = Instant::now();
            let mut bytes = Vec::new();
            loop {
                // Lê só o que já chegou, então nunca fica preso num ReadFile.
                let terminou = WaitForSingleObject(pi.hProcess, 10) == WAIT_OBJECT_0;
                ler_disponivel(read_pipe, &mut bytes);
                if terminou {
                    break;
                }
                if inicio.elapsed() >= LIMITE_COMANDO {
                    TerminateProcess(pi.hProcess, 1);
                    bytes.clear(); // saída pela metade não vale como resposta
                    break;
                }
            }
            resultado = String::from_utf8_lossy(&bytes).into_owned();
            CloseHandle(pi.hProcess);
            CloseHandle(pi.hThread);
        }
        CloseHandle(read_pipe);

        resultado.trim().to_string()
    }
}

unsafe fn ler_disponivel(pipe: HANDLE, destino: &mut Vec<u8>) {
    let mut buffer = [0u8; 4096];
    loop {
        let mut disponivel = 0u32;
        if PeekNamedPipe(pipe, null_mut(), 0, null_mut(), &mut disponivel, null_mut()) == 0 || disponivel == 0 {
            return;
        }
        let mut lidos = 0u32;
        let pedir = disponivel.min(buffer.len() as u32);
        if ReadFile(pipe, buffer.as_mut_ptr() as *mut _, pedir, &mut lidos, null_mut()) == 0 || lidos == 0 {
            return;
        }
        destino.extend_from_slice(&buffer[..lidos as usize]);
    }
}

// ---------------------------------------------------------------------------------------------
// Testes (funções puras do módulo)
// ---------------------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_modo_saida_reconhece_os_tres_modos() {
        assert_eq!(parse_modo_saida("Quiet"), Some(Modo::Quiet));
        assert_eq!(parse_modo_saida("balance"), Some(Modo::Balance));
        assert_eq!(parse_modo_saida("PERFORMANCE"), Some(Modo::Performance));
        assert_eq!(parse_modo_saida("  Power mode: Balance.\n"), Some(Modo::Balance));
    }

    #[test]
    fn parse_modo_saida_devolve_none_quando_nao_reconhece() {
        assert_eq!(parse_modo_saida(""), None);
        assert_eq!(parse_modo_saida("Erro: interface do driver não encontrada"), None);
        assert_eq!(parse_modo_saida("lorem ipsum dolor"), None);
    }

    #[test]
    fn parse_modo_resposta_le_o_json_do_toolkit() {
        assert_eq!(parse_modo_resposta(r#"{"Success":true,"Message":"performance"}"#), Some(Modo::Performance));
        assert_eq!(parse_modo_resposta(r#"{"Success":false,"Message":"quiet unavailable"}"#), None);
        assert_eq!(parse_modo_resposta(r#"{"Success":true,"Message":null}"#), None);
    }

    #[test]
    fn pedido_gravar_monta_o_json() {
        assert_eq!(pedido_gravar(Modo::Quiet), r#"{"Operation":5,"Name":"power-mode","Value":"quiet"}"#);
    }

    #[test]
    fn resolver_gui_path_usa_padrao_quando_config_vazio() {
        assert_eq!(resolver_gui_path(""), CAMINHO_GUI_LLT_PADRAO);
        assert_eq!(resolver_gui_path("   "), CAMINHO_GUI_LLT_PADRAO);
    }

    #[test]
    fn resolver_gui_path_respeita_config_customizado() {
        assert_eq!(resolver_gui_path("D:\\Apps\\LLT.exe"), "D:\\Apps\\LLT.exe");
    }

    #[test]
    fn erro_troca_tem_titulo_e_subtitulo_distintos_por_tipo() {
        let (t1, s1) = ErroTroca::LltSemResposta.mensagens();
        let (t2, s2) = ErroTroca::ModoNaoConfirmado.mensagens();
        assert!(!t1.is_empty() && !s1.is_empty() && !t2.is_empty() && !s2.is_empty());
        assert_ne!(t1, t2);
        assert!(t1.contains("Toolkit"));
        assert!(t2.contains("modo"));
    }

    #[test]
    fn parse_nome_tarefa_llt_encontra_a_tarefa_de_autorun() {
        let csv = "\"\\LenovoLegionToolkit_Autorun_6efcc882-924c-4cbc-8fec-f45c25696f98\",\"01/01/2099 00:00:00\",\"Pronto\"\r\n\"\\OutraTarefa\",\"01/01/2026 00:00:00\",\"Pronto\"";
        assert_eq!(
            parse_nome_tarefa_llt(csv),
            Some("LenovoLegionToolkit_Autorun_6efcc882-924c-4cbc-8fec-f45c25696f98".to_string())
        );
    }

    #[test]
    fn parse_nome_tarefa_llt_devolve_none_quando_nao_existe() {
        assert_eq!(parse_nome_tarefa_llt(""), None);
        assert_eq!(
            parse_nome_tarefa_llt("\"\\Microsoft\\Windows\\Foo\",\"01/01/2026 00:00:00\",\"Pronto\""),
            None
        );
    }
}
