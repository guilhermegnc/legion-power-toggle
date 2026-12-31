// Janela "Personalizar toast": um painel no mesmo vidro do toast, desenhado à mão (nada de
// controles clássicos do Win32), com pré-visualização ao vivo. Fecha no X ou no Esc.
//
// O painel é uma janela "layered" centralizada. Cada mudança redesenha o bitmap inteiro, e os
// cliques são resolvidos pela lista de áreas montada durante o próprio desenho.

use std::ptr::null_mut;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::Dialogs::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::config::{self, Forma, Posicao, Tema, ToastPrefs};
use crate::power;
use crate::toast::{self, Canvas, Cor};
use crate::util::wide;

const CLASSE: &str = "LegionPowerToggle_Settings";

const PAINEL_W: i32 = 420;
const M: i32 = 36; // margem transparente pra sombra
const PAD: i32 = 16;
const FONTE: &str = "Segoe UI Variable Text";

const BRANCO: Cor = (255, 255, 255);
const TEXTO: Cor = (246, 246, 248);
const PRETO: Cor = (0, 0, 0);
const FRACO: f32 = 0.62; // opacidade do texto secundário

#[derive(Clone, Copy, PartialEq)]
enum Controle {
    Opacidade,
    Desfoque,
    Refracao,
    Sombra,
    Duracao,
}

impl Controle {
    /// (rótulo, mínimo, máximo, passo)
    fn dados(self) -> (&'static str, u32, u32, u32) {
        match self {
            Controle::Opacidade => ("Opacidade", 15, 100, 1),
            Controle::Desfoque => ("Desfoque", 2, 24, 1),
            Controle::Refracao => ("Refração", 0, 100, 5),
            Controle::Sombra => ("Sombra", 0, 100, 5),
            Controle::Duracao => ("Duração", 800, 5000, 100),
        }
    }

    fn valor(self, p: &ToastPrefs) -> u32 {
        match self {
            Controle::Opacidade => p.opacidade as u32,
            Controle::Desfoque => p.desfoque as u32,
            Controle::Refracao => p.refracao as u32,
            Controle::Sombra if !p.sombra_ativa => 0,
            Controle::Sombra => p.sombra_intensidade as u32,
            Controle::Duracao => p.duracao_ms,
        }
    }

    fn definir(self, p: &mut ToastPrefs, v: u32) {
        match self {
            Controle::Opacidade => p.opacidade = v as u8,
            Controle::Desfoque => p.desfoque = v as u8,
            Controle::Refracao => p.refracao = v as u8,
            Controle::Sombra => {
                p.sombra_ativa = v > 0;
                p.sombra_intensidade = v as u8;
            }
            Controle::Duracao => p.duracao_ms = v,
        }
    }

    fn texto(self, v: u32) -> String {
        match self {
            Controle::Desfoque => format!("{v} px"),
            Controle::Duracao => format!("{},{} s", v / 1000, v % 1000 / 100),
            Controle::Sombra if v == 0 => "Sem".to_string(),
            _ => format!("{v}%"),
        }
    }
}

#[derive(Clone, Copy)]
enum Acao {
    Fechar,
    Tema(Tema),
    EscolherCor,
    Forma(Forma),
    Posicao(Posicao),
    /// Trilho de um controle deslizante: (controle, x inicial, largura).
    Deslizar(Controle, i32, i32),
    Padrao,
    Testar,
    Salvar,
}

struct Painel {
    hwnd: HWND,
    prefs: ToastPrefs,
    fundo: Vec<u32>, // tela atrás do painel, já borrada
    base: Vec<u32>,  // sombra + vidro prontos; só mudam se a altura mudar
    w: i32,
    h: i32,
    areas: Vec<(RECT, Acao)>,
    arrastando: Option<(Controle, i32, i32)>,
    cores_customizadas: [u32; 16],
}

static mut PAINEL: Option<Painel> = None;

unsafe fn painel() -> Option<&'static mut Painel> {
    (*std::ptr::addr_of_mut!(PAINEL)).as_mut()
}

// -------------------------------------------------------------------------------------------
// Desenho
// -------------------------------------------------------------------------------------------

struct Tela {
    c: Canvas,
    areas: Vec<(RECT, Acao)>,
    destaque: Cor,
}

impl Tela {
    fn caixa(&mut self, x: i32, y: i32, w: i32, h: i32, r: f32, cor: Cor, a: f32) {
        let (hw, hh) = (w as f32 / 2.0, h as f32 / 2.0);
        toast::desenhar_retangulo_arredondado(&mut self.c, x as f32 + hw, y as f32 + hh, hw, hh, r.min(hh), cor, a, 1.0);
    }

    fn texto(&mut self, t: &str, x: i32, y: i32, tam: i32, peso: i32, cor: Cor, a: f32) {
        self.c.texto(t, FONTE, tam, peso, x, y, cor, a);
    }

    fn centro(&mut self, t: &str, x: i32, y: i32, w: i32, h: i32, peso: i32, cor: Cor, a: f32) {
        let (tw, th) = toast::medir_texto(t, FONTE, 13, peso);
        self.texto(t, x + (w - tw) / 2, y + (h - th) / 2, 13, peso, cor, a);
    }

    fn area(&mut self, x: i32, y: i32, w: i32, h: i32, acao: Acao) {
        self.areas.push((RECT { left: x, top: y, right: x + w, bottom: y + h }, acao));
    }

    fn botao(&mut self, x: i32, y: i32, w: i32, rotulo: &str, principal: bool, acao: Acao) {
        let (fundo, a, cor, peso) =
            if principal { (self.destaque, 1.0, (16, 16, 20), 600) } else { (BRANCO, 0.12, TEXTO, 400) };
        self.caixa(x, y, w, 34, 14.0, fundo, a);
        self.centro(rotulo, x, y, w, 34, peso, cor, 1.0);
        self.area(x, y, w, 34, acao);
    }

    /// Controle segmentado: um "poço" com a opção escolhida em relevo.
    fn segmentos(&mut self, x: i32, y: i32, w: i32, opcoes: &[(&str, bool, Acao)]) {
        self.caixa(x, y, w, 32, 16.0, BRANCO, 0.065);
        let n = opcoes.len() as i32;
        let largura = (w - 6) / n;
        for (i, &(rotulo, ativo, acao)) in opcoes.iter().enumerate() {
            let sx = x + 3 + largura * i as i32;
            if ativo {
                self.caixa(sx, y + 3, largura, 26, 13.0, BRANCO, 0.17);
            }
            let (peso, a) = if ativo { (600, 1.0) } else { (400, FRACO) };
            self.centro(rotulo, sx, y, largura, 32, peso, TEXTO, a);
            self.area(sx, y, largura, 32, acao);
        }
    }

    fn deslizante(&mut self, x: i32, y: i32, w: i32, controle: Controle, prefs: &ToastPrefs) {
        let (rotulo, min, max, _) = controle.dados();
        let v = controle.valor(prefs);
        self.texto(rotulo, x, y + 6, 13, 400, TEXTO, 1.0);
        let valor = controle.texto(v);
        let largura_valor = toast::medir_texto(&valor, FONTE, 12, 400).0;
        self.texto(&valor, x + w - largura_valor, y + 7, 12, 400, TEXTO, FRACO);

        let (tx, tw) = (x + 94, w - 94 - 56);
        let frac = (v.clamp(min, max).saturating_sub(min)) as f32 / (max - min) as f32;
        let cheio = (frac * tw as f32) as i32;
        self.caixa(tx, y + 13, tw, 6, 3.0, BRANCO, 0.12);
        self.caixa(tx, y + 13, cheio.max(6), 6, 3.0, self.destaque, 1.0);
        self.caixa(tx + cheio - 8, y + 8, 16, 16, 8.0, BRANCO, 1.0);
        self.area(tx - 8, y, tw + 16, 32, Acao::Deslizar(controle, tx, tw));
    }
}

/// Fundo de amostra da pré-visualização: cores e linhas, pra dar pra ver vidro e refração.
fn amostra(w: i32, h: i32) -> Vec<u32> {
    (0..w * h)
        .map(|k| {
            let (x, y) = (k % w, k / w);
            let u = (x * 255 / w) as u32;
            if (x - 100).pow(2) + (y - 34).pow(2) < 42 * 42 {
                0xffb347
            } else if (x - 285).pow(2) + (y - 116).pow(2) < 52 * 52 {
                0x3ee0c0
            } else if (y / 14) % 2 == 0 && y % 14 < 4 && (x / 37) % 4 != 3 {
                0xe8e8f4
            } else {
                ((60 + u / 2) << 16) | (50 << 8) | (200 - u / 3)
            }
        })
        .collect()
}

/// Desenha o toast de verdade sobre o fundo de amostra e cola no painel, recortado na caixa.
fn previa(t: &mut Tela, x: i32, y: i32, w: i32, h: i32, prefs: &ToastPrefs) {
    let (cw, ch, fundo) = toast::previa(power::modo_atual_cache(), prefs, amostra);
    let (dx, dy) = ((w - cw) / 2, (h - ch) / 2);
    for py in 0..h {
        for px in 0..w {
            let d = toast::sd_round_rect(px as f32 + 0.5, py as f32 + 0.5, w as f32 / 2.0, h as f32 / 2.0, w as f32 / 2.0, h as f32 / 2.0, 16.0);
            let cobertura = (0.5 - d).clamp(0.0, 1.0);
            let (sx, sy) = (px - dx, py - dy);
            if cobertura <= 0.0 || sx < 0 || sy < 0 || sx >= cw || sy >= ch {
                continue;
            }
            let i = (sy * cw + sx) as usize;
            let (topo, baixo) = (fundo.0.px[i], fundo.1[i]);
            let inv = 255 - (topo >> 24);
            let canal = |s: u32| (((topo >> s) & 255) + ((baixo >> s) & 255) * inv / 255).min(255) as u8;
            t.c.blend(x + px, y + py, (canal(16), canal(8), canal(0)), cobertura);
        }
    }
}

/// Monta o painel inteiro. Devolve o bitmap e as áreas clicáveis.
fn montar(prefs: &ToastPrefs, base: &[u32], w: i32, h: i32) -> Tela {
    let mut t = Tela { c: Canvas::new(w, h), areas: Vec::new(), destaque: power::modo_atual_cache().cor_destaque() };
    t.c.px.copy_from_slice(base);
    let pw = w - M * 2;

    let x = M + PAD;
    let largura = pw - PAD * 2;
    let y = M + PAD;
    desenhar_resto(&mut t, prefs, x, y, largura);
    t
}

/// Sombra e vidro do painel.
fn vidro(fundo: &[u32], w: i32, h: i32) -> Vec<u32> {
    let mut c = Canvas::new(w, h);
    let (pw, ph) = (w - M * 2, h - M * 2);
    let (cx, cy, hw, hh) = (w as f32 / 2.0, h as f32 / 2.0, pw as f32 / 2.0, ph as f32 / 2.0);

    // vidro do painel (mais encorpado que o do toast, pra leitura)
    toast::desenhar_sombra(&mut c, cx, cy, hw, hh, 22.0, 0.8);
    for y in M..M + ph {
        let k = (y - M) as f32 / ph as f32;
        for x in M..M + pw {
            let d = toast::sd_round_rect(x as f32 + 0.5, y as f32 + 0.5, cx, cy, hw, hh, 22.0);
            let cobertura = (0.5 - d).clamp(0.0, 1.0);
            if cobertura > 0.0 {
                let atras = toast::saturar(fundo[(y * w + x) as usize], 1.55);
                c.blend(x, y, toast::misturar(atras, (18, 18, 24), 0.84 + 0.08 * k), cobertura);
                let borda = (1.0 - (d + 0.7).abs() / 1.2).clamp(0.0, 1.0);
                let diagonal = ((x - M) as f32 / pw as f32 + k - 1.0).abs().min(1.0);
                c.blend(x, y, BRANCO, borda * (0.10 + 0.35 * diagonal * diagonal));
            }
        }
    }

    c.px
}

fn desenhar_resto(t: &mut Tela, prefs: &ToastPrefs, x: i32, mut y: i32, largura: i32) {
    // cabeçalho
    t.texto("Personalizar toast", x, y, 17, 600, TEXTO, 1.0);
    t.caixa(x + largura - 28, y - 2, 28, 28, 14.0, BRANCO, 0.10);
    t.centro("×", x + largura - 28, y - 3, 28, 28, 400, TEXTO, 0.8);
    t.area(x + largura - 28, y - 2, 28, 28, Acao::Fechar);
    y += 38;

    previa(t, x, y, largura, 124, prefs);
    y += 124 + 12;

    // cartão: aparência
    let cor_propria = prefs.tema == Tema::Personalizado;
    let alto = 12 + 40 + if cor_propria { 36 } else { 0 } + 40 + 4 * 32 + 8;
    t.caixa(x, y, largura, alto, 16.0, BRANCO, 0.065);
    let (ix, iw) = (x + 12, largura - 24);
    let mut iy = y + 12;
    let temas: Vec<(&str, bool, Acao)> = Tema::TODOS.iter().map(|&q| (q.nome(), prefs.tema == q, Acao::Tema(q))).collect();
    t.segmentos(ix, iy, iw, &temas);
    iy += 40;
    if cor_propria {
        t.texto("Cor do vidro", ix, iy + 5, 13, 400, TEXTO, 1.0);
        t.caixa(ix + 94, iy, 28, 28, 14.0, BRANCO, 0.5);
        t.caixa(ix + 96, iy + 2, 24, 24, 12.0, prefs.cor_topo, 1.0);
        t.botao(ix + 132, iy - 3, 110, "Escolher…", false, Acao::EscolherCor);
        t.area(ix + 94, iy, 28, 28, Acao::EscolherCor);
        iy += 36;
    }
    let formas: Vec<(&str, bool, Acao)> = Forma::TODOS.iter().map(|&q| (q.nome(), prefs.forma == q, Acao::Forma(q))).collect();
    t.segmentos(ix, iy, iw, &formas);
    iy += 40;
    for controle in [Controle::Opacidade, Controle::Desfoque, Controle::Refracao, Controle::Sombra] {
        t.deslizante(ix, iy, iw, controle, prefs);
        iy += 32;
    }
    y += alto + 12;

    // cartão: posição (um mapa da tela, 3 x 2) e duração
    t.caixa(x, y, largura, 120, 16.0, BRANCO, 0.065);
    t.texto("Posição", ix, y + 12, 13, 400, TEXTO, 1.0);
    let (mx, mw) = (ix + 94, iw - 94);
    for (posicao, col, lin) in [
        (Posicao::SuperiorEsquerdo, 0, 0),
        (Posicao::SuperiorCentro, 1, 0),
        (Posicao::SuperiorDireito, 2, 0),
        (Posicao::InferiorEsquerdo, 0, 1),
        (Posicao::InferiorCentro, 1, 1),
        (Posicao::InferiorDireito, 2, 1),
    ] {
        let cw = (mw - 8) / 3;
        let (bx, by) = (mx + col * (cw + 4), y + 12 + lin * 32);
        let ativo = prefs.posicao == posicao;
        t.caixa(bx, by, cw, 28, 9.0, BRANCO, if ativo { 0.17 } else { 0.065 });
        let marca_x = bx + 6 + col * (cw - 30) / 2;
        let marca_y = by + 6 + lin * 10;
        let (cor, a) = if ativo { (t.destaque, 1.0) } else { (BRANCO, 0.3) };
        t.caixa(marca_x, marca_y, 18, 6, 3.0, cor, a);
        t.area(bx, by, cw, 28, Acao::Posicao(posicao));
    }
    t.deslizante(ix, y + 80, iw, Controle::Duracao, prefs);
    y += 120 + 14;

    // rodapé
    t.botao(x, y, 126, "Restaurar padrão", false, Acao::Padrao);
    t.botao(x + largura - 196, y, 92, "Testar", false, Acao::Testar);
    t.botao(x + largura - 96, y, 96, "Salvar", true, Acao::Salvar);
}

/// Altura do painel, que cresce quando a linha "Cor do vidro" aparece.
fn altura_painel(prefs: &ToastPrefs) -> i32 {
    let extra = if prefs.tema == Tema::Personalizado { 36 } else { 0 };
    PAD + 38 + 136 + (228 + extra) + 12 + 120 + 14 + 34 + PAD
}

// -------------------------------------------------------------------------------------------
// Janela
// -------------------------------------------------------------------------------------------

/// Copia a tela atrás do painel (com ele fora da frente) e borra.
unsafe fn capturar_fundo(x: i32, y: i32, w: i32, h: i32) -> Vec<u32> {
    let mut fundo = toast::capturar_tela(x, y, w, h);
    toast::borrar(&mut fundo, w, h, 16);
    fundo
}

unsafe fn redesenhar() {
    let Some(p) = painel() else { return };
    // O fundo foi capturado pra altura máxima, então o topo do painel nunca se move.
    let h = altura_painel(&p.prefs) + M * 2;
    if p.base.len() != (p.w * h) as usize {
        p.base = vidro(&p.fundo[..(p.w * h) as usize], p.w, h);
    }
    let tela = montar(&p.prefs, &p.base, p.w, h);
    p.h = h;
    p.areas = tela.areas;

    let hdc_tela = GetDC(0);
    let hdc_mem = CreateCompatibleDC(hdc_tela);
    let mut bits: *mut core::ffi::c_void = null_mut();
    let bmi = toast::bitmap_info(p.w, p.h);
    let hbm = CreateDIBSection(hdc_mem, &bmi, DIB_RGB_COLORS, &mut bits, 0, 0);
    std::ptr::copy_nonoverlapping(tela.c.px.as_ptr(), bits as *mut u32, tela.c.px.len());
    let antigo = SelectObject(hdc_mem, hbm);
    let tamanho = SIZE { cx: p.w, cy: p.h };
    let origem = POINT { x: 0, y: 0 };
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    UpdateLayeredWindow(p.hwnd, hdc_tela, null_mut(), &tamanho, hdc_mem, &origem, 0, &blend, ULW_ALPHA);
    SelectObject(hdc_mem, antigo);
    DeleteObject(hbm);
    DeleteDC(hdc_mem);
    ReleaseDC(0, hdc_tela);
}

/// Abre o painel (ou traz pra frente se já estiver aberto).
pub fn abrir() {
    unsafe {
        if let Some(p) = painel() {
            SetForegroundWindow(p.hwnd);
            return;
        }

        let hinstance = GetModuleHandleW(null_mut());
        let classe = wide(CLASSE);
        let wc = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: 0,
            hCursor: LoadCursorW(0, IDC_ARROW),
            hbrBackground: 0,
            lpszMenuName: null_mut(),
            lpszClassName: classe.as_ptr(),
        };
        RegisterClassW(&wc);

        let prefs = config::cfg().toast.clone();
        let mut area: RECT = std::mem::zeroed();
        SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut area as *mut _ as *mut core::ffi::c_void, 0);
        let w = PAINEL_W + M * 2;
        let h = altura_painel(&prefs) + M * 2;
        // centraliza pela altura máxima, pra linha extra de cor não sair da tela
        let mut maior = prefs.clone();
        maior.tema = Tema::Personalizado;
        let h_max = altura_painel(&maior) + M * 2;
        let x = (area.left + area.right - w) / 2;
        let y = ((area.top + area.bottom - h_max) / 2).max(area.top - M);
        let fundo = capturar_fundo(x, y, w, h_max);

        let titulo = wide("Personalizar toast");
        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOOLWINDOW,
            classe.as_ptr(),
            titulo.as_ptr(),
            WS_POPUP as u32,
            x,
            y,
            w,
            h,
            0,
            0,
            hinstance,
            null_mut(),
        );
        if hwnd == 0 {
            return;
        }
        PAINEL = Some(Painel {
            hwnd,
            prefs,
            fundo,
            base: Vec::new(),
            w,
            h,
            areas: Vec::new(),
            arrastando: None,
            cores_customizadas: [0x00FFFFFFu32; 16],
        });
        redesenhar();
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
        SetFocus(hwnd);
    }
}

unsafe fn escolher_cor(hwnd: HWND) {
    let Some(p) = painel() else { return };
    let atual = p.prefs.cor_topo;
    let mut customizadas = p.cores_customizadas;

    let mut cc: CHOOSECOLORW = std::mem::zeroed();
    cc.lStructSize = std::mem::size_of::<CHOOSECOLORW>() as u32;
    cc.hwndOwner = hwnd;
    cc.rgbResult = (atual.2 as u32) << 16 | (atual.1 as u32) << 8 | atual.0 as u32;
    cc.lpCustColors = customizadas.as_mut_ptr();
    cc.Flags = CC_FULLOPEN | CC_RGBINIT;
    // O diálogo roda o próprio loop de mensagens: nada do painel fica emprestado aqui.
    if ChooseColorW(&mut cc) == 0 {
        return;
    }
    let Some(p) = painel() else { return };
    let c = cc.rgbResult;
    let cor = ((c & 0xFF) as u8, ((c >> 8) & 0xFF) as u8, ((c >> 16) & 0xFF) as u8);
    p.cores_customizadas = customizadas;
    p.prefs.cor_topo = cor;
    p.prefs.cor_base = toast::misturar(cor, PRETO, 0.3);
    p.prefs.cor_borda = BRANCO;
}

unsafe fn arrastar(mouse_x: i32) {
    let Some(p) = painel() else { return };
    let Some((controle, x, largura)) = p.arrastando else { return };
    let (_, min, max, passo) = controle.dados();
    let frac = ((mouse_x - x) as f32 / largura as f32).clamp(0.0, 1.0);
    let v = min + (frac * ((max - min) / passo) as f32).round() as u32 * passo;
    if v != controle.valor(&p.prefs) {
        controle.definir(&mut p.prefs, v);
        redesenhar();
    }
}

unsafe fn salvar() {
    let Some(p) = painel() else { return };
    config::cfg().toast = p.prefs.clone();
    config::salvar();
    let hwnd = p.hwnd;
    let prefs = p.prefs.clone();
    DestroyWindow(hwnd);
    toast::mostrar_toast_com(power::modo_atual_cache(), &prefs);
}

unsafe fn executar(hwnd: HWND, acao: Acao, mouse_x: i32) {
    let Some(p) = painel() else { return };
    match acao {
        Acao::Fechar => {
            DestroyWindow(hwnd);
            return;
        }
        Acao::Tema(tema) => {
            p.prefs.tema = tema;
            if tema != Tema::Personalizado {
                (p.prefs.cor_topo, p.prefs.cor_base, p.prefs.cor_borda) = tema.cores();
            }
        }
        Acao::EscolherCor => escolher_cor(hwnd),
        Acao::Forma(forma) => p.prefs.forma = forma,
        Acao::Posicao(posicao) => p.prefs.posicao = posicao,
        Acao::Deslizar(controle, x, largura) => {
            p.arrastando = Some((controle, x, largura));
            SetCapture(hwnd);
            arrastar(mouse_x);
            return;
        }
        Acao::Padrao => p.prefs = ToastPrefs::default(),
        Acao::Testar => {
            toast::mostrar_toast_com(power::modo_atual_cache(), &p.prefs);
            return;
        }
        Acao::Salvar => {
            salvar();
            return;
        }
    }
    redesenhar();
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let mouse_x = (lparam & 0xffff) as i16 as i32;
    let mouse_y = ((lparam >> 16) & 0xffff) as i16 as i32;
    let area_em = |x: i32, y: i32| {
        painel().and_then(|p| {
            p.areas
                .iter()
                .find(|(r, _)| x >= r.left && x < r.right && y >= r.top && y < r.bottom)
                .map(|(_, a)| *a)
        })
    };
    match msg {
        WM_LBUTTONDOWN => {
            if let Some(acao) = area_em(mouse_x, mouse_y) {
                executar(hwnd, acao, mouse_x);
            }
            0
        }
        WM_MOUSEMOVE => {
            arrastar(mouse_x);
            let mao = area_em(mouse_x, mouse_y).is_some();
            SetCursor(LoadCursorW(0, if mao { IDC_HAND } else { IDC_ARROW }));
            0
        }
        WM_LBUTTONUP => {
            if let Some(p) = painel() {
                p.arrastando = None;
            }
            ReleaseCapture();
            0
        }
        WM_SETCURSOR => 1, // o cursor é escolhido no WM_MOUSEMOVE
        WM_KEYDOWN => {
            match wparam as u16 {
                VK_ESCAPE => {
                    DestroyWindow(hwnd);
                }
                VK_RETURN => salvar(),
                _ => {}
            }
            0
        }
        WM_CLOSE => {
            DestroyWindow(hwnd);
            0
        }
        WM_DESTROY => {
            *std::ptr::addr_of_mut!(PAINEL) = None;
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
