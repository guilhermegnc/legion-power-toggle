// Configuração baseada em arquivo texto (sem dependências externas de parsing, pra manter o
// binário pequeno) + integração com o Registro do Windows pro autostart. Guarda tanto o
// atalho/caminho do llt quanto as preferências visuais do toast (tudo customizável pela
// tela de configurações, aberta pelo menu da bandeja).

use std::fs;
use std::path::PathBuf;
use std::ptr::{addr_of_mut, null_mut};

use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;

use crate::util::wide;

const NOME_CHAVE_AUTOSTART: &str = "LegionPowerToggle";
const CAMINHO_RUN: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";

// -------------------------------------------------------------------------------------------
// Enums de preferências (com conversão pra/de texto, usados no config.txt e nos combos da UI)
// -------------------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tema {
    Smooth,
    Prata,
    MeiaNoite,
    Personalizado,
}

impl Tema {
    pub const TODOS: [Tema; 4] = [Tema::Smooth, Tema::Prata, Tema::MeiaNoite, Tema::Personalizado];

    pub fn nome(self) -> &'static str {
        match self {
            Tema::Smooth => "Escuro",
            Tema::Prata => "Claro",
            Tema::MeiaNoite => "Noite",
            Tema::Personalizado => "Cor",
        }
    }

    fn chave(self) -> &'static str {
        match self {
            Tema::Smooth => "smooth",
            Tema::Prata => "prata",
            Tema::MeiaNoite => "meianoite",
            Tema::Personalizado => "personalizado",
        }
    }

    fn de_chave(s: &str) -> Tema {
        match s {
            "meianoite" => Tema::MeiaNoite,
            "personalizado" => Tema::Personalizado,
            "prata" => Tema::Prata,
            _ => Tema::Smooth,
        }
    }

    /// Cores (topo, base, borda) do preset. Ignorado quando o tema é Personalizado.
    pub fn cores(self) -> ((u8, u8, u8), (u8, u8, u8), (u8, u8, u8)) {
        match self {
            Tema::Smooth => ((19, 19, 24), (13, 13, 17), (255, 255, 255)),
            Tema::Prata => ((246, 246, 249), (230, 232, 240), (255, 255, 255)),
            Tema::MeiaNoite => ((28, 30, 42), (10, 11, 18), (110, 130, 200)),
            Tema::Personalizado => ((19, 19, 24), (13, 13, 17), (255, 255, 255)),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Forma {
    Arredondado,
    Quadrado,
    Capsula,
}

impl Forma {
    pub const TODOS: [Forma; 3] = [Forma::Arredondado, Forma::Quadrado, Forma::Capsula];

    pub fn nome(self) -> &'static str {
        match self {
            Forma::Arredondado => "Arredondado",
            Forma::Quadrado => "Quadrado",
            Forma::Capsula => "Cápsula",
        }
    }

    fn chave(self) -> &'static str {
        match self {
            Forma::Arredondado => "arredondado",
            Forma::Quadrado => "quadrado",
            Forma::Capsula => "capsula",
        }
    }

    fn de_chave(s: &str) -> Forma {
        match s {
            "quadrado" => Forma::Quadrado,
            "capsula" => Forma::Capsula,
            _ => Forma::Arredondado,
        }
    }

    /// Raio de canto, dado o alto do cartão (usado pela Cápsula, que é sempre altura/2).
    pub fn raio(self, altura_card: f32) -> f32 {
        match self {
            Forma::Arredondado => 22.0,
            Forma::Quadrado => 6.0,
            Forma::Capsula => altura_card / 2.0,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Posicao {
    InferiorDireito,
    InferiorEsquerdo,
    SuperiorDireito,
    SuperiorEsquerdo,
    SuperiorCentro,
    InferiorCentro,
}

impl Posicao {
    fn chave(self) -> &'static str {
        match self {
            Posicao::InferiorDireito => "inferior_direito",
            Posicao::InferiorEsquerdo => "inferior_esquerdo",
            Posicao::SuperiorDireito => "superior_direito",
            Posicao::SuperiorEsquerdo => "superior_esquerdo",
            Posicao::SuperiorCentro => "superior_centro",
            Posicao::InferiorCentro => "inferior_centro",
        }
    }

    fn de_chave(s: &str) -> Posicao {
        match s {
            "inferior_esquerdo" => Posicao::InferiorEsquerdo,
            "superior_direito" => Posicao::SuperiorDireito,
            "superior_esquerdo" => Posicao::SuperiorEsquerdo,
            "superior_centro" => Posicao::SuperiorCentro,
            "inferior_centro" => Posicao::InferiorCentro,
            _ => Posicao::InferiorDireito,
        }
    }

    /// true se o toast fica colado na borda de cima (então a animação desliza de cima pra baixo).
    pub fn no_topo(self) -> bool {
        matches!(self, Posicao::SuperiorDireito | Posicao::SuperiorEsquerdo | Posicao::SuperiorCentro)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PesoFonte {
    Regular,
    Semibold,
    Bold,
}

impl PesoFonte {
    pub fn valor(self) -> i32 {
        match self {
            PesoFonte::Regular => 400,
            PesoFonte::Semibold => 600,
            PesoFonte::Bold => 700,
        }
    }

    fn chave(self) -> &'static str {
        match self {
            PesoFonte::Regular => "regular",
            PesoFonte::Semibold => "semibold",
            PesoFonte::Bold => "bold",
        }
    }

    fn de_chave(s: &str) -> PesoFonte {
        match s {
            "regular" => PesoFonte::Regular,
            "bold" => PesoFonte::Bold,
            _ => PesoFonte::Semibold,
        }
    }
}

// -------------------------------------------------------------------------------------------
// Preferências visuais do toast
// -------------------------------------------------------------------------------------------

#[derive(Clone)]
pub struct ToastPrefs {
    pub tema: Tema,
    pub cor_topo: (u8, u8, u8),
    pub cor_base: (u8, u8, u8),
    pub cor_borda: (u8, u8, u8),
    pub opacidade: u8, // 15-100 (%)
    pub fonte: String,
    pub peso_titulo: PesoFonte,
    pub tamanho_titulo: i32, // px, 14-26
    pub desfoque: u8, // raio do blur, 2-24 px
    pub refracao: u8, // 0-100 (%)
    pub forma: Forma,
    pub posicao: Posicao,
    pub duracao_ms: u32, // tempo visível antes do fade-out, 800-5000
    pub sombra_ativa: bool,
    pub sombra_intensidade: u8, // 0-100 (%)
}

impl Default for ToastPrefs {
    fn default() -> Self {
        let (topo, base, borda) = Tema::Smooth.cores();
        ToastPrefs {
            tema: Tema::Smooth,
            cor_topo: topo,
            cor_base: base,
            cor_borda: borda,
            opacidade: 36,
            fonte: "Segoe UI Variable Text".to_string(),
            peso_titulo: PesoFonte::Semibold,
            tamanho_titulo: 18,
            desfoque: 9,
            refracao: 50,
            forma: Forma::Arredondado,
            posicao: Posicao::InferiorDireito,
            duracao_ms: 1500,
            sombra_ativa: true,
            sombra_intensidade: 60,
        }
    }
}

// -------------------------------------------------------------------------------------------
// Config geral (hotkey + llt + toast)
// -------------------------------------------------------------------------------------------

pub struct Config {
    pub hotkey_mods: u32,
    pub hotkey_vk: u32,
    pub llt_path: String,
    /// Caminho do executável da GUI do Legion Toolkit — usado pra reabri-lo quando o CLI
    /// falha porque ele não está rodando. Vazio = padrão de Program Files.
    pub llt_gui_path: String,
    /// Reabrir o Toolkit quando ele fechar.
    pub vigiar_llt: bool,
    pub toast: ToastPrefs,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            // Padrão: Ctrl + Alt + P  ("P" de Power)
            hotkey_mods: MOD_CONTROL | MOD_ALT,
            hotkey_vk: b'P' as u32,
            llt_path: "llt".to_string(),
            llt_gui_path: String::new(),
            vigiar_llt: true,
            toast: ToastPrefs::default(),
        }
    }
}

fn pasta_config() -> PathBuf {
    let base = std::env::var("APPDATA").unwrap_or_else(|_| ".".to_string());
    PathBuf::from(base).join("LegionPowerToggle")
}

fn arquivo_config() -> PathBuf {
    pasta_config().join("config.txt")
}

fn hex(cor: (u8, u8, u8)) -> String {
    format!("{:02X}{:02X}{:02X}", cor.0, cor.1, cor.2)
}

fn de_hex(s: &str, padrao: (u8, u8, u8)) -> (u8, u8, u8) {
    let s = s.trim_start_matches('#');
    if s.len() != 6 {
        return padrao;
    }
    let r = u8::from_str_radix(&s[0..2], 16);
    let g = u8::from_str_radix(&s[2..4], 16);
    let b = u8::from_str_radix(&s[4..6], 16);
    match (r, g, b) {
        (Ok(r), Ok(g), Ok(b)) => (r, g, b),
        _ => padrao,
    }
}

impl Config {
    fn carregar() -> Config {
        let caminho = arquivo_config();
        if let Ok(texto) = fs::read_to_string(&caminho) {
            Config::parse(&texto)
        } else {
            let _ = fs::create_dir_all(pasta_config());
            let padrao = Config::default();
            let _ = fs::write(&caminho, padrao.serializar());
            padrao
        }
    }

    fn parse(texto: &str) -> Config {
        let mut cfg = Config::default();
        let mut tema_lido = Tema::Smooth;
        for linha in texto.lines() {
            let linha = linha.trim();
            if linha.is_empty() || linha.starts_with('#') {
                continue;
            }
            let Some((chave, valor)) = linha.split_once('=') else {
                continue;
            };
            let chave = chave.trim();
            let valor = valor.trim();
            match chave {
                "hotkey_mods" => cfg.hotkey_mods = parse_mods(valor),
                "hotkey_key" => cfg.hotkey_vk = parse_vk(valor),
                "llt_path" => {
                    if !valor.is_empty() {
                        cfg.llt_path = valor.to_string();
                    }
                }
                "llt_gui_path" => cfg.llt_gui_path = valor.to_string(),
                "vigiar_llt" => cfg.vigiar_llt = valor != "0" && valor != "false",
                "toast_tema" => tema_lido = Tema::de_chave(valor),
                "toast_cor_topo" => cfg.toast.cor_topo = de_hex(valor, cfg.toast.cor_topo),
                "toast_cor_base" => cfg.toast.cor_base = de_hex(valor, cfg.toast.cor_base),
                "toast_cor_borda" => cfg.toast.cor_borda = de_hex(valor, cfg.toast.cor_borda),
                "toast_opacidade" => {
                    cfg.toast.opacidade = valor.parse::<u8>().unwrap_or(36).clamp(15, 100)
                }
                "toast_fonte" => {
                    if !valor.is_empty() {
                        cfg.toast.fonte = valor.to_string();
                    }
                }
                "toast_peso" => cfg.toast.peso_titulo = PesoFonte::de_chave(valor),
                "toast_tamanho" => {
                    cfg.toast.tamanho_titulo = valor.parse::<i32>().unwrap_or(19).clamp(14, 26)
                }
                "toast_desfoque" => cfg.toast.desfoque = valor.parse::<u8>().unwrap_or(9).clamp(2, 24),
                "toast_refracao" => cfg.toast.refracao = valor.parse::<u8>().unwrap_or(50).min(100),
                "toast_forma" => cfg.toast.forma = Forma::de_chave(valor),
                "toast_posicao" => cfg.toast.posicao = Posicao::de_chave(valor),
                "toast_duracao_ms" => {
                    cfg.toast.duracao_ms = valor.parse::<u32>().unwrap_or(1500).clamp(800, 5000)
                }
                "toast_sombra_ativa" => cfg.toast.sombra_ativa = valor == "1" || valor == "true",
                "toast_sombra_intensidade" => {
                    cfg.toast.sombra_intensidade = valor.parse::<u8>().unwrap_or(30).clamp(0, 100)
                }
                _ => {}
            }
        }
        cfg.toast.tema = tema_lido;
        // Config de antes do visual Smooth (sem "toast_estilo"): aplica a aparência nova,
        // mantendo posição, duração e formato. Cores personalizadas não são tocadas.
        if !texto.contains("toast_estilo=") && tema_lido != Tema::Personalizado {
            let novo = ToastPrefs::default();
            cfg.toast = ToastPrefs {
                posicao: cfg.toast.posicao,
                duracao_ms: cfg.toast.duracao_ms,
                forma: cfg.toast.forma,
                sombra_ativa: cfg.toast.sombra_ativa,
                ..novo
            };
            return cfg;
        }
        // Só o tema "Cor" usa as cores do arquivo; os demais sempre seguem o preset (inclusive
        // quem tinha o antigo "escuro" salvo, que agora cai no tema Escuro atual).
        if tema_lido != Tema::Personalizado {
            let (topo, base, borda) = tema_lido.cores();
            cfg.toast.cor_topo = topo;
            cfg.toast.cor_base = base;
            cfg.toast.cor_borda = borda;
        }
        cfg
    }

    fn serializar(&self) -> String {
        format!(
"# Legion Power Toggle - configuração
#
# hotkey_mods  : combine com + -> ctrl, alt, shift, win
# hotkey_key   : uma letra ou tecla (ex: P, F13, SPACE)
# llt_path     : caminho completo pro llt.exe, ou apenas \"llt\" se estiver no PATH
# llt_gui_path : caminho do \"Lenovo Legion Toolkit.exe\" (GUI) — usado pra reabri-lo quando
#                uma troca de modo falha por ele não estar aberto. Deixe vazio pra usar o
#                padrão: C:\\Program Files\\LenovoLegionToolkit\\Lenovo Legion Toolkit.exe
#
# As opções toast_* também podem ser editadas por aqui, mas o mais fácil é usar a tela
# de configurações: clique com o botão direito no ícone da bandeja -> Personalizar toast.
#
hotkey_mods={}
hotkey_key={}
llt_path={}
llt_gui_path={}
vigiar_llt={}
toast_estilo=2
toast_tema={}
toast_cor_topo={}
toast_cor_base={}
toast_cor_borda={}
toast_opacidade={}
toast_desfoque={}
toast_refracao={}
toast_fonte={}
toast_peso={}
toast_tamanho={}
toast_forma={}
toast_posicao={}
toast_duracao_ms={}
toast_sombra_ativa={}
toast_sombra_intensidade={}
",
            nome_mods(self.hotkey_mods),
            nome_vk(self.hotkey_vk),
            self.llt_path,
            self.llt_gui_path,
            self.vigiar_llt as u8,
            self.toast.tema.chave(),
            hex(self.toast.cor_topo),
            hex(self.toast.cor_base),
            hex(self.toast.cor_borda),
            self.toast.opacidade,
            self.toast.desfoque,
            self.toast.refracao,
            self.toast.fonte,
            self.toast.peso_titulo.chave(),
            self.toast.tamanho_titulo,
            self.toast.forma.chave(),
            self.toast.posicao.chave(),
            self.toast.duracao_ms,
            if self.toast.sombra_ativa { 1 } else { 0 },
            self.toast.sombra_intensidade,
        )
    }
}

fn parse_mods(valor: &str) -> u32 {
    let mut mods = 0u32;
    for parte in valor.split('+') {
        match parte.trim().to_lowercase().as_str() {
            "ctrl" | "control" => mods |= MOD_CONTROL,
            "alt" => mods |= MOD_ALT,
            "shift" => mods |= MOD_SHIFT,
            "win" | "windows" => mods |= MOD_WIN,
            _ => {}
        }
    }
    if mods == 0 {
        mods = MOD_CONTROL | MOD_ALT;
    }
    mods
}

fn nome_mods(mods: u32) -> String {
    [(MOD_CONTROL, "ctrl"), (MOD_ALT, "alt"), (MOD_SHIFT, "shift"), (MOD_WIN, "win")]
        .iter()
        .filter(|(m, _)| mods & m != 0)
        .map(|(_, n)| *n)
        .collect::<Vec<_>>()
        .join("+")
}

fn nome_vk(vk: u32) -> String {
    match vk {
        0x20 => "SPACE".to_string(),
        0x70..=0x7E => format!("F{}", vk - 0x6F),
        _ => char::from_u32(vk).unwrap_or('P').to_string(),
    }
}

fn parse_vk(valor: &str) -> u32 {
    let v = valor.trim().to_uppercase();
    if v.len() == 1 {
        return v.chars().next().unwrap() as u32;
    }
    match v.as_str() {
        "SPACE" => 0x20,
        "F1" => 0x70,
        "F2" => 0x71,
        "F3" => 0x72,
        "F4" => 0x73,
        "F5" => 0x74,
        "F6" => 0x75,
        "F7" => 0x76,
        "F8" => 0x77,
        "F9" => 0x78,
        "F10" => 0x79,
        "F11" => 0x7A,
        "F12" => 0x7B,
        "F13" => 0x7C,
        "F14" => 0x7D,
        "F15" => 0x7E,
        _ => b'P' as u32,
    }
}

// -------------------------------------------------------------------------------------------
// Instância global de Config (única, single-thread — toda a app roda na thread de mensagens)
// -------------------------------------------------------------------------------------------

static mut CONFIG: Option<Config> = None;

/// Carrega o config.txt (ou cria um com os padrões). Chamar uma vez, no início do main().
pub fn carregar() {
    unsafe {
        *addr_of_mut!(CONFIG) = Some(Config::carregar());
    }
}

/// Acesso mutável à configuração atual.
pub fn cfg() -> &'static mut Config {
    unsafe {
        (*addr_of_mut!(CONFIG))
            .as_mut()
            .expect("config não carregada — chame config::carregar() no início do main()")
    }
}

/// Regrava o config.txt inteiro com o estado atual de `cfg()`.
pub fn salvar() {
    let caminho = arquivo_config();
    let _ = fs::create_dir_all(pasta_config());
    let _ = fs::write(&caminho, cfg().serializar());
}

// -------------------------------------------------------------------------------------------
// Autostart via HKCU\...\Run
// -------------------------------------------------------------------------------------------

fn caminho_executavel() -> String {
    std::env::current_exe()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default()
}

pub fn autostart_ativo() -> bool {
    unsafe {
        let subkey = wide(CAMINHO_RUN);
        let mut hkey: HKEY = 0;
        if RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut hkey) != 0 {
            return false;
        }
        let nome = wide(NOME_CHAVE_AUTOSTART);
        let mut tipo: u32 = 0;
        let status = RegQueryValueExW(
            hkey,
            nome.as_ptr(),
            null_mut(),
            &mut tipo,
            null_mut(),
            null_mut(),
        );
        RegCloseKey(hkey);
        status == 0
    }
}

pub fn alternar_autostart() {
    if autostart_ativo() {
        desativar_autostart();
    } else {
        ativar_autostart();
    }
}

fn ativar_autostart() {
    unsafe {
        let subkey = wide(CAMINHO_RUN);
        let mut hkey: HKEY = 0;
        let status = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            null_mut(),
            0,
            KEY_WRITE,
            null_mut(),
            &mut hkey,
            null_mut(),
        );
        if status != 0 {
            return;
        }
        let nome = wide(NOME_CHAVE_AUTOSTART);
        let valor = wide(&format!("\"{}\"", caminho_executavel()));
        let bytes = valor.len() * 2;
        RegSetValueExW(
            hkey,
            nome.as_ptr(),
            0,
            REG_SZ,
            valor.as_ptr() as *const u8,
            bytes as u32,
        );
        RegCloseKey(hkey);
    }
}

fn desativar_autostart() {
    unsafe {
        let subkey = wide(CAMINHO_RUN);
        let mut hkey: HKEY = 0;
        if RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_WRITE, &mut hkey) != 0 {
            return;
        }
        let nome = wide(NOME_CHAVE_AUTOSTART);
        RegDeleteValueW(hkey, nome.as_ptr());
        RegCloseKey(hkey);
    }
}

// -------------------------------------------------------------------------------------------
// Testes (parsing do config.txt)
// -------------------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_llt_gui_path_quando_presente() {
        let cfg = Config::parse("llt_gui_path=C:\\Meu LLT\\Lenovo Legion Toolkit.exe\n");
        assert_eq!(cfg.llt_gui_path, "C:\\Meu LLT\\Lenovo Legion Toolkit.exe");
    }

    #[test]
    fn salvar_mantem_o_atalho_e_o_vidro() {
        let a = Config::parse("toast_estilo=2\nhotkey_mods=ctrl+shift\nhotkey_key=F13\ntoast_desfoque=4\ntoast_refracao=80\n");
        let b = Config::parse(&a.serializar());
        assert_eq!((a.hotkey_mods, a.hotkey_vk), (b.hotkey_mods, b.hotkey_vk));
        assert_eq!((b.toast.desfoque, b.toast.refracao), (4, 80));
    }

    #[test]
    fn escuro_antigo_vira_o_escuro_atual() {
        let cfg = Config::parse("toast_estilo=2\ntoast_tema=escuro\ntoast_cor_topo=1C1C1E\n");
        assert_eq!(cfg.toast.tema, Tema::Smooth);
        assert_eq!(cfg.toast.cor_topo, Tema::Smooth.cores().0);
    }

    #[test]
    fn vigia_fica_ligado_por_padrao_e_pode_ser_desligado() {
        assert!(Config::parse("").vigiar_llt);
        let a = Config::parse("vigiar_llt=0\n");
        assert!(!Config::parse(&a.serializar()).vigiar_llt);
    }

    #[test]
    fn config_antiga_ganha_o_visual_smooth() {
        let cfg = Config::parse("toast_tema=prata\ntoast_cor_topo=EEEFF1\ntoast_posicao=superior_centro\n");
        assert_eq!(cfg.toast.tema, Tema::Smooth);
        assert!(cfg.toast.posicao == Posicao::SuperiorCentro);
    }

    #[test]
    fn config_nova_respeita_o_tema_escolhido() {
        let cfg = Config::parse("toast_estilo=2\ntoast_tema=prata\n");
        assert_eq!(cfg.toast.tema, Tema::Prata);
    }

    #[test]
    fn llt_gui_path_fica_vazio_por_padrao() {
        let cfg = Config::parse("hotkey_key=P\n");
        assert_eq!(cfg.llt_gui_path, "");
    }
}
