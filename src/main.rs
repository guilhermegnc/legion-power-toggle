// Legion Power Toggle
// Alterna o modo de energia (Quiet / Balance / Performance) via `llt` (Legion Toolkit CLI),
// acionado por atalho de teclado global, com uma notificação "toast" customizada em estilo
// iOS (cantos arredondados, sombra suave, leve gradiente de vidro) e ícone na bandeja do sistema.
//
// Sem console, sem janela visível em modo normal: fica residente e "acorda" via hotkey.

#![windows_subsystem = "windows"]

use std::mem::size_of;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

mod config;
mod power;
mod settings_ui;
mod toast;
mod util;

use util::wide;

// ---------------------------------------------------------------------------------------------
// Identificadores de mensagens / comandos
// ---------------------------------------------------------------------------------------------

const WM_APP_TRAYICON: u32 = WM_APP + 1;
const WM_APP_EXTERNAL_TOGGLE: u32 = WM_APP + 2;
const WM_APP_ENERGIA: u32 = WM_APP + 3; // avisos da thread que fala com o llt

// Mensagem broadcast que o Explorer dispara toda vez que a área de notificação
// (re)fica pronta — inclusive no boot, se o Explorer ainda não tinha terminado de
// inicializar quando este app (iniciado via chave Run) chamou Shell_NotifyIconW pela
// primeira vez. Sem isso, o NIM_ADD inicial pode ser descartado silenciosamente pelo
// Explorer e o ícone nunca aparece, mesmo com o processo rodando normalmente.
static mut WM_TASKBARCREATED: u32 = 0;

const ID_HOTKEY: i32 = 1;

const CMD_QUIET: u32 = 1001;
const CMD_BALANCE: u32 = 1002;
const CMD_PERFORMANCE: u32 = 1003;
const CMD_AUTOSTART: u32 = 1004;
const CMD_VIGIAR: u32 = 1008;
const CMD_EXIT: u32 = 1005;
const CMD_CUSTOMIZE: u32 = 1006;
const CMD_REPAIR_TRAY: u32 = 1007;

const CLASS_NAME: &str = "LegionPowerToggle_HiddenWnd";
const MUTEX_NAME: &str = "Local\\LegionPowerToggle_SingleInstance";
const TRAY_UID: u32 = 7801;

// ---------------------------------------------------------------------------------------------
// Estado global da aplicação (single-threaded, mensagens do Windows)
// ---------------------------------------------------------------------------------------------

struct AppState {
    hwnd: HWND,
    tray_icon: HICON,
}

static mut APP: Option<AppState> = None;

fn app() -> &'static mut AppState {
    unsafe {
        (*std::ptr::addr_of_mut!(APP))
            .as_mut()
            .expect("app não inicializado")
    }
}

// ---------------------------------------------------------------------------------------------
// Argumentos de linha de comando (--toggle / --quiet / --balance / --performance)
//
// Permite acionar um modo específico direto (não só alternar) a partir de qualquer atalho do
// Windows, AutoHotkey, PowerToys, etc. — ex.:
//   lpt.exe --performance
// Se já existe uma instância rodando, o comando é encaminhado pra ela; senão, é executado
// assim que a nova instância termina de inicializar.
// ---------------------------------------------------------------------------------------------

fn parse_acao(args: &[String]) -> Option<usize> {
    match args.get(1).map(|s| s.trim_start_matches('-').to_lowercase()) {
        Some(a) if a == "toggle" || a == "alternar" => Some(0),
        Some(a) if a == "quiet" || a == "silencioso" => Some(1),
        Some(a) if a == "balance" || a == "equilibrado" => Some(2),
        Some(a) if a == "performance" || a == "desempenho" => Some(3),
        Some(a) if a == "r" || a == "repair-tray" || a == "reparartray" || a == "fixtray" || a == "reparar-tray" => Some(4),
        _ => None, // nenhum argumento reconhecido: só inicia residente, sem agir
    }
}

// ---------------------------------------------------------------------------------------------
// main
// ---------------------------------------------------------------------------------------------

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let acao = parse_acao(&args);

    unsafe {
        // Garante uma única instância. Se já existe, encaminha a ação (toggle ou um modo
        // específico) pra instância que já está rodando e sai — assim, rodar o .exe de novo
        // (com ou sem argumento) também funciona como um gatilho manual, além do atalho.
        let mutex_name = wide(MUTEX_NAME);
        let mutex = CreateMutexW(null_mut(), 1, mutex_name.as_ptr());
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let class = wide(CLASS_NAME);
            let existing = FindWindowW(class.as_ptr(), null_mut());
            if existing != 0 {
                // Sem argumento reconhecido, uma segunda execução ainda funciona como
                // gatilho manual de "alternar" (comportamento útil pra um atalho fixado
                // na barra de tarefas, por exemplo).
                PostMessageW(existing, WM_APP_EXTERNAL_TOGGLE, acao.unwrap_or(0), 0);
            }
            if mutex != 0 {
                CloseHandle(mutex);
            }
            return;
        }

        config::carregar();

        // Precisa ser registrado ANTES de criar a janela: se o Explorer ainda não
        // tiver terminado de subir a bandeja neste momento do boot, é essa mensagem
        // que vai avisar quando ela finalmente estiver pronta pra receber o ícone.
        let nome_taskbar_created = wide("TaskbarCreated");
        WM_TASKBARCREATED = RegisterWindowMessageW(nome_taskbar_created.as_ptr());

        let hinstance = GetModuleHandleW(null_mut());
        let class_name = wide(CLASS_NAME);

        let wc = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: 0,
            hCursor: 0,
            hbrBackground: 0,
            lpszMenuName: null_mut(),
            lpszClassName: class_name.as_ptr(),
        };
        RegisterClassW(&wc);

        // Janela "message-only": não aparece, só recebe hotkey / timer / bandeja.
        let hwnd = CreateWindowExW(
            0,
            class_name.as_ptr(),
            class_name.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            0,
            hinstance,
            null_mut(),
        );

        let tray_icon = toast::criar_icone_bandeja(power::modo_atual_cache());

        APP = Some(AppState { hwnd, tray_icon });

        registrar_hotkey();
        criar_tray_icon();

        // Lê o modo real em segundo plano: o ícone aparece na hora e se corrige em seguida.
        power::iniciar_trabalhador(hwnd, WM_APP_ENERGIA);
        pedir(power::Pedido::Sincronizar);

        power::definir_vigia(config::cfg().vigiar_llt);
        let (llt, gui) = caminhos_llt();
        power::iniciar_vigia(llt, gui);

        // Se a primeira execução já veio com um argumento (ex.: chamada direta via atalho
        // configurado pra um modo específico), executa assim que o loop de mensagens começar.
        if let Some(codigo) = acao {
            PostMessageW(hwnd, WM_APP_EXTERNAL_TOGGLE, codigo, 0);
        }

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, 0, 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        CloseHandle(mutex);
    }
}

unsafe fn registrar_hotkey() {
    let a = app();
    let c = config::cfg();
    UnregisterHotKey(a.hwnd, ID_HOTKEY);
    RegisterHotKey(a.hwnd, ID_HOTKEY, c.hotkey_mods | MOD_NOREPEAT, c.hotkey_vk);
}

unsafe fn criar_tray_icon() {
    let a = app();
    let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
    nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = a.hwnd;
    nid.uID = TRAY_UID;
    nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
    nid.uCallbackMessage = WM_APP_TRAYICON;
    nid.hIcon = a.tray_icon;
    let tip = wide("Legion Power Toggle");
    let n = tip.len().min(nid.szTip.len() - 1);
    nid.szTip[..n].copy_from_slice(&tip[..n]);
    Shell_NotifyIconW(NIM_ADD, &mut nid);

    let mut version_nid = nid;
    version_nid.Anonymous.uVersion = NOTIFYICON_VERSION_4;
    Shell_NotifyIconW(NIM_SETVERSION, &mut version_nid);
}

unsafe fn atualizar_tray_icon() {
    let a = app();
    DestroyIcon(a.tray_icon);
    a.tray_icon = toast::criar_icone_bandeja(power::modo_atual_cache());
    let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
    nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = a.hwnd;
    nid.uID = TRAY_UID;
    nid.uFlags = NIF_ICON;
    nid.hIcon = a.tray_icon;
    Shell_NotifyIconW(NIM_MODIFY, &mut nid);
}

unsafe fn remover_tray_icon() {
    let a = app();
    let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
    nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = a.hwnd;
    nid.uID = TRAY_UID;
    Shell_NotifyIconW(NIM_DELETE, &mut nid);
}

/// Remove e recria o ícone do zero — usado pra "reparar" a bandeja quando outro app
/// (ex: os que injetam na barra de tarefas/bandeja) deixa o ícone num estado zumbi,
/// sem precisar reiniciar o Windows. Disparado via `lpt -r` (ou `lpt --repair-tray`).
unsafe fn reparar_tray_icon() {
    remover_tray_icon();
    criar_tray_icon();
}

// ---------------------------------------------------------------------------------------------
// Ação principal: alterna o modo e mostra o toast
// ---------------------------------------------------------------------------------------------

fn alternar_modo() {
    pedir(power::Pedido::Alternar);
}

fn definir_modo(modo: power::Modo) {
    pedir(power::Pedido::Definir(modo));
}

fn pedir(pedido: power::Pedido) {
    let (llt, gui) = caminhos_llt();
    power::pedir(pedido, llt, gui);
}

/// Caminhos (CLI e GUI) do LLT a partir da config — clonados pra não segurar uma referência
/// mutável à config enquanto outras funções a acessam.
fn caminhos_llt() -> (String, String) {
    let c = config::cfg();
    (c.llt_path.clone(), power::resolver_gui_path(&c.llt_gui_path))
}

// ---------------------------------------------------------------------------------------------
// Menu de contexto da bandeja
// ---------------------------------------------------------------------------------------------

unsafe fn mostrar_menu_contexto() {
    let a = app();
    let mut pt: POINT = std::mem::zeroed();
    GetCursorPos(&mut pt);

    let menu = CreatePopupMenu();
    let modo = power::modo_atual_cache();

    let flag = |ativo: bool| -> u32 {
        if ativo {
            MF_STRING | MF_CHECKED
        } else {
            MF_STRING
        }
    };

    AppendMenuW(
        menu,
        flag(modo == power::Modo::Quiet),
        CMD_QUIET as usize,
        wide("Silencioso").as_ptr(),
    );
    AppendMenuW(
        menu,
        flag(modo == power::Modo::Balance),
        CMD_BALANCE as usize,
        wide("Equilibrado").as_ptr(),
    );
    AppendMenuW(
        menu,
        flag(modo == power::Modo::Performance),
        CMD_PERFORMANCE as usize,
        wide("Desempenho").as_ptr(),
    );
    AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
    AppendMenuW(
        menu,
        MF_STRING,
        CMD_CUSTOMIZE as usize,
        wide("Personalizar toast...").as_ptr(),
    );
    AppendMenuW(
        menu,
        flag(config::autostart_ativo()),
        CMD_AUTOSTART as usize,
        wide("Iniciar com o Windows").as_ptr(),
    );
    AppendMenuW(
        menu,
        flag(config::cfg().vigiar_llt),
        CMD_VIGIAR as usize,
        wide("Reabrir o Toolkit se fechar").as_ptr(),
    );
    AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
    AppendMenuW(
        menu,
        MF_STRING,
        CMD_REPAIR_TRAY as usize,
        wide("Reparar ícone da bandeja").as_ptr(),
    );
    AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
    AppendMenuW(menu, MF_STRING, CMD_EXIT as usize, wide("Sair").as_ptr());

    // Necessário pro menu fechar corretamente ao clicar fora dele.
    SetForegroundWindow(a.hwnd);
    TrackPopupMenu(
        menu,
        TPM_RIGHTALIGN | TPM_BOTTOMALIGN,
        pt.x,
        pt.y,
        0,
        a.hwnd,
        null_mut(),
    );
    PostMessageW(a.hwnd, WM_NULL, 0, 0);
    DestroyMenu(menu);
}

// ---------------------------------------------------------------------------------------------
// WndProc
// ---------------------------------------------------------------------------------------------

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_TASKBARCREATED {
        // A bandeja do Explorer acabou de (re)aparecer — refaz o NIM_ADD, porque
        // qualquer ícone anterior foi descartado junto com a bandeja antiga.
        criar_tray_icon();
        return 0;
    }
    match msg {
        WM_HOTKEY => {
            if wparam as i32 == ID_HOTKEY {
                alternar_modo();
            }
            0
        }
        WM_APP_EXTERNAL_TOGGLE => {
            match wparam {
                1 => definir_modo(power::Modo::Quiet),
                2 => definir_modo(power::Modo::Balance),
                3 => definir_modo(power::Modo::Performance),
                4 => reparar_tray_icon(),
                _ => alternar_modo(),
            }
            0
        }
        WM_APP_ENERGIA => {
            match wparam {
                power::AVISO_MODO => toast::mostrar_toast(power::modo_de_codigo(lparam)),
                power::AVISO_ABRINDO => toast::mostrar_toast_abrindo(),
                power::AVISO_ERRO => {
                    let (titulo, subtitulo) = power::erro_de_codigo(lparam).mensagens();
                    toast::mostrar_toast_erro(titulo, subtitulo);
                }
                _ => {}
            }
            atualizar_tray_icon();
            0
        }
        WM_APP_TRAYICON => {
            let evento = (lparam as u32) & 0xffff;
            match evento {
                WM_LBUTTONUP => alternar_modo(),
                WM_RBUTTONUP | WM_CONTEXTMENU => mostrar_menu_contexto(),
                _ => {}
            }
            0
        }
        WM_COMMAND => {
            let id = (wparam & 0xffff) as u32;
            match id {
                CMD_QUIET => definir_modo(power::Modo::Quiet),
                CMD_BALANCE => definir_modo(power::Modo::Balance),
                CMD_PERFORMANCE => definir_modo(power::Modo::Performance),
                CMD_AUTOSTART => config::alternar_autostart(),
                CMD_VIGIAR => {
                    let ativo = !config::cfg().vigiar_llt;
                    config::cfg().vigiar_llt = ativo;
                    config::salvar();
                    power::definir_vigia(ativo);
                }
                CMD_CUSTOMIZE => settings_ui::abrir(),
                CMD_REPAIR_TRAY => reparar_tray_icon(),
                CMD_EXIT => {
                    remover_tray_icon();
                    PostQuitMessage(0);
                }
                _ => {}
            }
            0
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
