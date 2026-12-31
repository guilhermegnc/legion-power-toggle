// Toast no estilo dos widgets do Smooth (github.com/fursonek/smooth): vidro translúcido com
// reflexo, borda que pega luz em dois cantos, sombra larga, ícone num quadrado arredondado e
// três bolinhas à direita indicando o modo. Tudo desenhado à mão num buffer ARGB pré-multiplicado,
// sem dependências externas.
//
// O "vidro" é uma foto do que está atrás do toast, borrada uma única vez na hora de mostrar.
// A animação (fade + slide) só muda posição e alfa via UpdateLayeredWindow.

use std::ptr::null_mut;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::SystemInformation::GetTickCount;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::config::{Posicao, Tema, ToastPrefs};
use crate::power::Modo;
use crate::util::wide;

// -------------------------------------------------------------------------------------------
// Layout / aparência
// -------------------------------------------------------------------------------------------

const CARD_W_MIN: i32 = 300;
const CARD_H: i32 = 76;
const PAD: i32 = 16;
const ICONE: i32 = 44;
const TEXTO_X: i32 = PAD + ICONE + 14;
const AREA_BOLINHAS: i32 = 28; // espaço reservado à direita do texto
const MARGIN: i32 = 36; // espaço ao redor pra sombra "vazar"
const DISTANCIA_TELA: i32 = 16; // do cartão até a borda da área de trabalho

const SHADOW_REACH: f32 = 30.0;
const SHADOW_OFFSET_Y: f32 = 5.0;
const LENTE_BORDA: f32 = 16.0; // largura da beirada que refrata
const LENTE_FORCA_MAX: f32 = 36.0; // deslocamento do fundo com a refração em 100%, em px

const FADE_IN_MS: u32 = 170;
const FADE_OUT_MS: u32 = 230;
const SLIDE_PX: f32 = 16.0;
const TICK_MS: u32 = 15;

const TOAST_CLASS: &str = "LegionPowerToggle_Toast";

// -------------------------------------------------------------------------------------------
// Canvas ARGB pré-multiplicado
// -------------------------------------------------------------------------------------------

pub struct Canvas {
    w: i32,
    h: i32,
    pub px: Vec<u32>,
}

impl Canvas {
    pub fn new(w: i32, h: i32) -> Canvas {
        Canvas {
            w,
            h,
            px: vec![0u32; (w * h) as usize],
        }
    }

    #[inline]
    pub fn blend(&mut self, x: i32, y: i32, cor: (u8, u8, u8), alpha: f32) {
        if x < 0 || y < 0 || x >= self.w || y >= self.h || alpha <= 0.0 {
            return;
        }
        let a = (alpha.clamp(0.0, 1.0) * 255.0) as u32;
        let idx = (y * self.w + x) as usize;
        let existente = self.px[idx];
        let ea = (existente >> 24) & 0xff;
        let er = (existente >> 16) & 0xff;
        let eg = (existente >> 8) & 0xff;
        let eb = existente & 0xff;

        let sr = (cor.0 as u32 * a) / 255;
        let sg = (cor.1 as u32 * a) / 255;
        let sb = (cor.2 as u32 * a) / 255;
        let inv = 255 - a;

        let na = (a + ea * inv / 255).min(255);
        let nr = (sr + er * inv / 255).min(255);
        let ng = (sg + eg * inv / 255).min(255);
        let nb = (sb + eb * inv / 255).min(255);

        self.px[idx] = (na << 24) | (nr << 16) | (ng << 8) | nb;
    }

    /// Escreve um texto com o canto superior esquerdo em (x, y), rasterizando só a área dele.
    pub fn texto(&mut self, t: &str, fonte: &str, tam: i32, peso: i32, x: i32, y: i32, cor: Cor, a: f32) {
        let (w, h) = medir_texto(t, fonte, tam, peso);
        let (w, h) = (w + 4, h);
        let mascara = renderizar_mascara_texto(w, h, t, fonte, tam, peso, 0, 0);
        for (i, &m) in mascara.iter().enumerate() {
            let i = i as i32;
            self.blend(x + i % w, y + i / w, cor, (m & 0xff) as f32 / 255.0 * a);
        }
    }
}

/// SDF de retângulo arredondado (fórmula clássica de Inigo Quilez).
/// Retorna a distância até a borda: negativo dentro, positivo fora.
pub fn sd_round_rect(px: f32, py: f32, cx: f32, cy: f32, hw: f32, hh: f32, r: f32) -> f32 {
    let qx = (px - cx).abs() - hw + r;
    let qy = (py - cy).abs() - hh + r;
    let ax = qx.max(0.0);
    let ay = qy.max(0.0);
    (ax * ax + ay * ay).sqrt() + qx.max(qy).min(0.0) - r
}

pub fn desenhar_retangulo_arredondado(
    canvas: &mut Canvas,
    cx: f32,
    cy: f32,
    hw: f32,
    hh: f32,
    r: f32,
    cor: (u8, u8, u8),
    opacidade: f32,
    suavizacao: f32,
) {
    let x0 = ((cx - hw - suavizacao).floor() as i32).max(0);
    let x1 = ((cx + hw + suavizacao).ceil() as i32).min(canvas.w - 1);
    let y0 = ((cy - hh - suavizacao).floor() as i32).max(0);
    let y1 = ((cy + hh + suavizacao).ceil() as i32).min(canvas.h - 1);

    for y in y0..=y1 {
        for x in x0..=x1 {
            let d = sd_round_rect(x as f32 + 0.5, y as f32 + 0.5, cx, cy, hw, hh, r);
            let cobertura = (0.5 - d / suavizacao.max(0.001)).clamp(0.0, 1.0);
            if cobertura > 0.0 {
                canvas.blend(x, y, cor, cobertura * opacidade);
            }
        }
    }
}

/// Sombra igual à do Smooth: uma queda larga e suave mais uma sombra curta de contato.
pub fn desenhar_sombra(c: &mut Canvas, cx: f32, cy: f32, hw: f32, hh: f32, r: f32, forca: f32) {
    for y in 0..c.h {
        for x in 0..c.w {
            let d = sd_round_rect(x as f32 + 0.5, y as f32 + 0.5, cx, cy + SHADOW_OFFSET_Y, hw, hh, r);
            let larga = (1.0 - (d / SHADOW_REACH + 0.12).clamp(0.0, 1.0)).powi(3) * 0.62;
            let curta = (1.0 - (d / (SHADOW_REACH * 0.22)).clamp(0.0, 1.0)).powi(2) * 0.30;
            c.blend(x, y, (0, 0, 0), (larga + curta) * forca);
        }
    }
}

pub type Cor = (u8, u8, u8);

pub fn misturar(a: Cor, b: Cor, t: f32) -> Cor {
    let m = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t).round() as u8;
    (m(a.0, b.0), m(a.1, b.1), m(a.2, b.2))
}

// -------------------------------------------------------------------------------------------
// Fundo fosco: copia a tela atrás do toast, borra e devolve a saturação perdida
// -------------------------------------------------------------------------------------------

/// Pixels 0x00RRGGBB da região da tela. Janelas "layered" (o próprio toast) não entram.
pub unsafe fn capturar_tela(x: i32, y: i32, w: i32, h: i32) -> Vec<u32> {
    let hdc_tela = GetDC(0);
    let hdc_mem = CreateCompatibleDC(hdc_tela);
    let mut bits: *mut core::ffi::c_void = null_mut();
    let bmi = bitmap_info(w, h);
    let hbm = CreateDIBSection(hdc_mem, &bmi, DIB_RGB_COLORS, &mut bits, 0, 0);
    let antigo = SelectObject(hdc_mem, hbm);
    BitBlt(hdc_mem, 0, 0, w, h, hdc_tela, x, y, SRCCOPY);
    GdiFlush();
    let saida = std::slice::from_raw_parts(bits as *const u32, (w * h) as usize).to_vec();
    SelectObject(hdc_mem, antigo);
    DeleteObject(hbm);
    DeleteDC(hdc_mem);
    ReleaseDC(0, hdc_tela);
    saida
}

/// Box blur separável, três passadas (fica bem próximo de um gaussiano).
pub fn borrar(px: &mut [u32], w: i32, h: i32, raio: i32) {
    let mut tmp = vec![0u32; px.len()];
    for _ in 0..3 {
        passada(px, &mut tmp, w, h, 1, w, raio); // horizontal
        passada(&tmp, px, h, w, w, 1, raio); // vertical
    }
}

fn passada(src: &[u32], dst: &mut [u32], comprimento: i32, linhas: i32, passo: i32, salto: i32, raio: i32) {
    let n = (raio * 2 + 1) as u32;
    for l in 0..linhas {
        let em = |i: i32| src[(l * salto + i.clamp(0, comprimento - 1) * passo) as usize];
        let (mut r, mut g, mut b) = (0u32, 0u32, 0u32);
        for i in -raio..=raio {
            let p = em(i);
            r += (p >> 16) & 255;
            g += (p >> 8) & 255;
            b += p & 255;
        }
        for i in 0..comprimento {
            dst[(l * salto + i * passo) as usize] = ((r / n) << 16) | ((g / n) << 8) | (b / n);
            let (sai, entra) = (em(i - raio), em(i + raio + 1));
            r = r + ((entra >> 16) & 255) - ((sai >> 16) & 255);
            g = g + ((entra >> 8) & 255) - ((sai >> 8) & 255);
            b = b + (entra & 255) - (sai & 255);
        }
    }
}

pub fn saturar(p: u32, k: f32) -> Cor {
    let (r, g, b) = (((p >> 16) & 255) as f32, ((p >> 8) & 255) as f32, (p & 255) as f32);
    let cinza = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    let f = |v: f32| (cinza + (v - cinza) * k).clamp(0.0, 255.0) as u8;
    (f(r), f(g), f(b))
}

pub fn bitmap_info(w: i32, h: i32) -> BITMAPINFO {
    let mut bmi: BITMAPINFO = unsafe { std::mem::zeroed() };
    bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
    bmi.bmiHeader.biWidth = w;
    bmi.bmiHeader.biHeight = -h; // top-down
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi.bmiHeader.biCompression = BI_RGB as u32;
    bmi
}

// -------------------------------------------------------------------------------------------
// Ícone do cabeçalho, desenhado por distância (não depende de fonte de ícones)
// -------------------------------------------------------------------------------------------

fn dist_segmento(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let (vx, vy, wx, wy) = (bx - ax, by - ay, px - ax, py - ay);
    let t = ((wx * vx + wy * vy) / (vx * vx + vy * vy)).clamp(0.0, 1.0);
    ((wx - vx * t).powi(2) + (wy - vy * t).powi(2)).sqrt()
}

/// Medidor com o ponteiro na posição do modo; `None` desenha um "!" (erro).
/// `escala` 1.0 é o tamanho do toast; `peso` engrossa o traço (ícones pequenos).
fn desenhar_glifo(c: &mut Canvas, cx: f32, cy: f32, modo: Option<usize>, cor: Cor, escala: f32, peso: f32) {
    let alcance = (14.0 * escala) as i32;
    for y in (cy as i32 - alcance)..(cy as i32 + alcance) {
        for x in (cx as i32 - alcance)..(cx as i32 + alcance) {
            let (dx, dy) = ((x as f32 + 0.5 - cx) / escala, (y as f32 + 0.5 - cy) / escala);
            let d = match modo {
                Some(m) => {
                    let (dy, raio) = (dy - 2.0, 9.0);
                    // arco de 240°, aberto embaixo
                    let arco = if dy <= raio * 0.5 {
                        ((dx * dx + dy * dy).sqrt() - raio).abs()
                    } else {
                        ((dx.abs() - raio * 0.866).powi(2) + (dy - raio * 0.5).powi(2)).sqrt()
                    };
                    let ang = [-60f32, 0.0, 60.0][m.min(2)].to_radians();
                    let ponteiro = dist_segmento(dx, dy, 0.0, 0.0, ang.sin() * 5.5, -ang.cos() * 5.5);
                    arco.min(ponteiro).min((dx * dx + dy * dy).sqrt() - 0.8) - 1.1 * peso
                }
                None => {
                    let haste = dist_segmento(dx, dy, 0.0, -7.0, 0.0, 2.0);
                    haste.min((dx * dx + (dy - 7.0).powi(2)).sqrt()) - 1.4 * peso
                }
            };
            c.blend(x, y, cor, (0.5 - d * escala).clamp(0.0, 1.0));
        }
    }
}

// -------------------------------------------------------------------------------------------
// Texto via GDI, usado só como máscara de cobertura (antialiased grayscale sobre fundo preto)
// -------------------------------------------------------------------------------------------

unsafe fn criar_fonte(fonte: &str, tamanho_px: i32, peso: i32) -> HFONT {
    let nome = wide(fonte);
    CreateFontW(
        -tamanho_px,
        0,
        0,
        0,
        peso,
        0,
        0,
        0,
        DEFAULT_CHARSET as u32,
        OUT_OUTLINE_PRECIS as u32,
        CLIP_DEFAULT_PRECIS as u32,
        ANTIALIASED_QUALITY as u32,
        (DEFAULT_PITCH | FF_DONTCARE) as u32,
        nome.as_ptr(),
    )
}

/// (largura, altura) do texto em pixels.
pub fn medir_texto(texto: &str, fonte: &str, tamanho_px: i32, peso: i32) -> (i32, i32) {
    unsafe {
        let hdc = CreateCompatibleDC(0);
        let hfont = criar_fonte(fonte, tamanho_px, peso);
        let antiga = SelectObject(hdc, hfont);
        let t = wide(texto);
        let mut sz: SIZE = std::mem::zeroed();
        GetTextExtentPoint32W(hdc, t.as_ptr(), (t.len() - 1) as i32, &mut sz);
        SelectObject(hdc, antiga);
        DeleteObject(hfont);
        DeleteDC(hdc);
        (sz.cx, sz.cy)
    }
}

fn renderizar_mascara_texto(
    w: i32,
    h: i32,
    texto: &str,
    fonte: &str,
    tamanho_px: i32,
    peso: i32,
    x: i32,
    y: i32,
) -> Vec<u32> {
    unsafe {
        let hdc_tela = GetDC(0);
        let hdc_mem = CreateCompatibleDC(hdc_tela);

        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = w;
        bmi.bmiHeader.biHeight = -h; // top-down
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB as u32;

        let mut bits: *mut core::ffi::c_void = null_mut();
        let hbm = CreateDIBSection(hdc_mem, &bmi, DIB_RGB_COLORS, &mut bits, 0, 0);

        let old_bmp = SelectObject(hdc_mem, hbm);

        SetBkMode(hdc_mem, OPAQUE as i32);
        SetBkColor(hdc_mem, 0x00000000);
        SetTextColor(hdc_mem, 0x00FFFFFF);

        let hfont = criar_fonte(fonte, tamanho_px, peso);
        let old_font = SelectObject(hdc_mem, hfont);

        let texto_w = wide(texto);
        TextOutW(hdc_mem, x, y, texto_w.as_ptr(), (texto_w.len() - 1) as i32);

        SelectObject(hdc_mem, old_font);
        DeleteObject(hfont);
        SelectObject(hdc_mem, old_bmp);

        let total = (w * h) as usize;
        let slice = std::slice::from_raw_parts(bits as *const u32, total);
        let saida = slice.to_vec();

        DeleteObject(hbm);
        DeleteDC(hdc_mem);
        ReleaseDC(0, hdc_tela);

        saida
    }
}

// -------------------------------------------------------------------------------------------
// Monta o desenho completo do toast pra um modo específico
// -------------------------------------------------------------------------------------------

/// Quadrado arredondado na cor do modo, um pouco mais claro em cima.
fn desenhar_quadrado_modo(c: &mut Canvas, cx: f32, cy: f32, meio: f32, raio: f32, destaque: Cor) {
    let y0 = cy - meio;
    for y in y0 as i32..(cy + meio).ceil() as i32 {
        let t = ((y as f32 + 0.5 - y0) / (meio * 2.0)).clamp(0.0, 1.0);
        let cor = misturar(misturar(destaque, (255, 255, 255), 0.18), misturar(destaque, (0, 0, 0), 0.22), t);
        for x in (cx - meio) as i32..(cx + meio).ceil() as i32 {
            let d = sd_round_rect(x as f32 + 0.5, y as f32 + 0.5, cx, cy, meio, meio, raio);
            c.blend(x, y, cor, (0.5 - d).clamp(0.0, 1.0));
        }
    }
}

/// Cor da bolinha/acento do toast de erro (vermelho do Smooth).
const COR_ERRO: Cor = (248, 113, 113);

/// O que o toast mostra. `modo` (0..=2) liga o controle segmentado; `None` é o toast de erro.
struct Conteudo<'a> {
    titulo: &'a str,
    subtitulo: &'a str,
    destaque: Cor,
    modo: Option<usize>,
    espera: bool, // "abrindo o Toolkit": três pontos no ícone
}

fn tamanho_subtitulo(prefs: &ToastPrefs) -> i32 {
    (prefs.tamanho_titulo - 5).max(11)
}

/// Tamanho do cartão: cresce na largura se o texto não couber.
fn tamanho_cartao(info: &Conteudo, prefs: &ToastPrefs) -> (i32, i32) {
    let t = medir_texto(info.titulo, &prefs.fonte, prefs.tamanho_titulo, prefs.peso_titulo.valor()).0;
    let s = medir_texto(info.subtitulo, &prefs.fonte, tamanho_subtitulo(prefs), 400).0;
    let direita = if info.modo.is_some() { PAD + AREA_BOLINHAS } else { PAD + 4 };
    ((TEXTO_X + t.max(s) + direita).max(CARD_W_MIN), CARD_H)
}

/// `fundo` é a tela atrás do canvas inteiro (mesmo tamanho), ainda sem blur.
fn renderizar_toast_conteudo(
    info: &Conteudo,
    prefs: &ToastPrefs,
    card_w: i32,
    card_h: i32,
    fundo: Vec<u32>,
) -> Canvas {
    let mut c = Canvas::new(card_w + MARGIN * 2, card_h + MARGIN * 2);
    let (hw, hh) = (card_w as f32 / 2.0, card_h as f32 / 2.0);
    let (cx, cy) = (MARGIN as f32 + hw, MARGIN as f32 + hh);
    let topo_y = MARGIN as f32;
    let raio = prefs.forma.raio(card_h as f32).min(hh).min(hw);
    let opacidade = prefs.opacidade as f32 / 100.0;

    // O tema Smooth puxa o vidro de leve pra cor do modo, como o Smooth faz com o wallpaper.
    let (mut topo, mut base) = (prefs.cor_topo, prefs.cor_base);
    if prefs.tema == Tema::Smooth {
        topo = misturar(topo, info.destaque, 0.07);
        base = misturar(base, info.destaque, 0.05);
    }
    let luminancia = 0.299 * topo.0 as f32 + 0.587 * topo.1 as f32 + 0.114 * topo.2 as f32;
    let claro = luminancia > 150.0;
    let branco = (255, 255, 255);
    let preto = (0, 0, 0);
    let (texto, sobre, a_dim) = if claro {
        ((22, 22, 26), preto, 0.62)
    } else {
        ((246, 246, 248), branco, 0.68)
    };

    // 1) sombra
    if prefs.sombra_ativa {
        let forca = (prefs.sombra_intensidade as f32 / 100.0) * 1.4;
        desenhar_sombra(&mut c, cx, cy, hw, hh, raio, forca);
    }

    // 2) vidro: fundo borrado com refração na beirada + tinta + reflexo diagonal + borda
    let mut suave = fundo.clone();
    borrar(&mut suave, c.w, c.h, prefs.desfoque as i32);
    let mut nitido = fundo;
    borrar(&mut nitido, c.w, c.h, 2);
    let saturacao = if claro { 1.35 } else { 1.55 };
    let forca_borda = if claro { 1.4 } else { 1.0 };
    // A tinta engrossa sozinha quando o fundo atrapalharia a leitura (ex.: janela branca).
    let mut soma = 0.0;
    for y in MARGIN..MARGIN + card_h {
        for x in MARGIN..MARGIN + card_w {
            let p = suave[(y * c.w + x) as usize];
            soma += 0.299 * ((p >> 16) & 255) as f32 + 0.587 * ((p >> 8) & 255) as f32 + 0.114 * (p & 255) as f32;
        }
    }
    let media = soma / (card_w * card_h) as f32;
    let minima = if claro {
        (165.0 - media) / (245.0 - media).max(1.0)
    } else {
        (media - 115.0) / (media - 18.0).max(1.0)
    };
    let opacidade = opacidade.max(minima);

    for y in MARGIN..MARGIN + card_h {
        let t = (y - MARGIN) as f32 / card_h as f32;
        let tinta = misturar(topo, base, t);
        let a_tinta = (opacidade + 0.08 * t).min(0.98);
        for x in MARGIN..MARGIN + card_w {
            let d = sd_round_rect(x as f32 + 0.5, y as f32 + 0.5, cx, cy, hw, hh, raio);
            let cobertura = (0.5 - d).clamp(0.0, 1.0);
            if cobertura <= 0.0 {
                continue;
            }
            // refração: perto da beirada, amostra o fundo deslocado pra fora (com um leve
            // desvio de cor), e mais nítido que no miolo
            let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
            let sd = |a: f32, b: f32| sd_round_rect(a, b, cx, cy, hw, hh, raio);
            let (gx, gy) = (sd(px + 0.5, py) - sd(px - 0.5, py), sd(px, py + 0.5) - sd(px, py - 0.5));
            let g = gx.hypot(gy).max(1e-4);
            let prof = (-d / LENTE_BORDA).clamp(0.0, 1.0);
            let beira = (1.0 - prof).powf(2.4);
            let forca = prefs.refracao as f32 * LENTE_FORCA_MAX / 100.0;
            let (ox, oy) = (gx / g * beira * forca, gy / g * beira * forca);
            let largura = c.w;
            let altura = c.h;
            let amostra = |img: &[u32], k: f32| {
                let ax = ((px + ox * k) as i32).clamp(0, largura - 1);
                let ay = ((py + oy * k) as i32).clamp(0, altura - 1);
                img[(ay * largura + ax) as usize]
            };
            let borrado = amostra(&suave, 0.6);
            let claro_px = (amostra(&nitido, 0.86) & 0xff0000)
                | (amostra(&nitido, 1.0) & 0x00ff00)
                | (amostra(&nitido, 1.14) & 0x0000ff);
            let atras = misturar(
                saturar(borrado, saturacao),
                saturar(claro_px, saturacao),
                (1.0 - prof).powf(1.3) * 0.85,
            );
            c.blend(x, y, misturar(atras, tinta, a_tinta * (1.0 - 0.42 * beira)), cobertura);

            let u = (x - MARGIN) as f32 / card_w as f32;
            // faixa de luz inclinada atravessando o vidro
            let faixa = (x - MARGIN) as f32 - (y - MARGIN) as f32 * 1.6;
            let reflexo = (-((faixa / card_w as f32 - 0.58) / 0.10).powi(2)).exp() * 0.07;
            c.blend(x, y, branco, reflexo * cobertura);

            // borda: forte nos cantos superior esquerdo e inferior direito, discreta no resto
            let diagonal = (u + t - 1.0).abs().min(1.0);
            let borda = (1.0 - (d + 0.7).abs() / 1.2).clamp(0.0, 1.0);
            c.blend(x, y, prefs.cor_borda, borda * (0.14 + 0.55 * diagonal * diagonal) * forca_borda);
        }
    }

    // 3) ícone num quadrado arredondado na cor do modo, um pouco mais claro em cima
    let meio_icone = ICONE as f32 / 2.0;
    let icone_cx = topo_y + PAD as f32 + meio_icone;
    desenhar_quadrado_modo(&mut c, icone_cx, cy, meio_icone, raio.min(13.0), info.destaque);
    if info.espera {
        for i in -1..=1 {
            desenhar_retangulo_arredondado(&mut c, icone_cx + i as f32 * 9.0, cy, 3.0, 3.0, 3.0, branco, 1.0, 1.0);
        }
    } else {
        desenhar_glifo(&mut c, icone_cx, cy, info.modo, branco, 1.0, 1.0);
    }

    let escrever = |c: &mut Canvas, t: &str, tam: i32, peso: i32, x: i32, y: i32, cor: Cor, a: f32| {
        if !claro {
            c.texto(t, &prefs.fonte, tam, peso, x, y + 1, preto, 0.35 * a);
        }
        c.texto(t, &prefs.fonte, tam, peso, x, y, cor, a);
    };

    // 4) título + subtítulo, centralizados na altura do ícone
    let (tam_t, peso_t) = (prefs.tamanho_titulo, prefs.peso_titulo.valor());
    let tam_s = tamanho_subtitulo(prefs);
    let alt_t = medir_texto(info.titulo, &prefs.fonte, tam_t, peso_t).1;
    let alt_s = medir_texto(info.subtitulo, &prefs.fonte, tam_s, 400).1;
    let y_t = cy as i32 - (alt_t + alt_s) / 2;
    escrever(&mut c, info.titulo, tam_t, peso_t, MARGIN + TEXTO_X, y_t, texto, 1.0);
    escrever(&mut c, info.subtitulo, tam_s, 400, MARGIN + TEXTO_X, y_t + alt_t, texto, a_dim);

    // 5) três bolinhas: Silencioso, Equilibrado, Desempenho (de cima pra baixo)
    if let Some(ativo) = info.modo {
        let x = topo_y + card_w as f32 - 22.0;
        for i in 0..3 {
            let y = cy + (i as f32 - 1.0) * 11.0;
            if i == ativo {
                // halo + bolinha acesa
                desenhar_retangulo_arredondado(&mut c, x, y, 4.0, 4.0, 4.0, info.destaque, 0.45, 7.0);
                desenhar_retangulo_arredondado(&mut c, x, y, 4.0, 4.0, 4.0, info.destaque, 1.0, 1.0);
            } else {
                desenhar_retangulo_arredondado(&mut c, x, y, 3.0, 3.0, 3.0, sobre, 0.28, 1.0);
            }
        }
    }

    c
}

// -------------------------------------------------------------------------------------------
// Janela do toast: layered + topmost + sem roubar foco
// -------------------------------------------------------------------------------------------

struct EstadoToast {
    hwnd: HWND,
    hdc_mem: HDC,
    hbitmap: HBITMAP,
    hdc_mem_old_bmp: HBITMAP,
    inicio_tick: u32,
    rest_x: i32,
    rest_y: i32,
    w: i32,
    h: i32,
    hold_ms: u32,
    desloc_sinal: f32,
    ultimo: (u8, i32), // último alfa e Y enviados
}

static mut TOAST: Option<EstadoToast> = None;

unsafe fn destruir_toast_atual() {
    if let Some(t) = (*std::ptr::addr_of_mut!(TOAST)).take() {
        SelectObject(t.hdc_mem, t.hdc_mem_old_bmp);
        DeleteObject(t.hbitmap);
        DeleteDC(t.hdc_mem);
        if IsWindow(t.hwnd) != 0 {
            KillTimer(t.hwnd, 1);
            DestroyWindow(t.hwnd);
        }
    }
}

fn registrar_classe_toast(hinstance: HINSTANCE) {
    unsafe {
        let nome = wide(TOAST_CLASS);
        let wc = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(toast_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: 0,
            hCursor: LoadCursorW(0, IDC_ARROW),
            hbrBackground: 0,
            lpszMenuName: null_mut(),
            lpszClassName: nome.as_ptr(),
        };
        RegisterClassW(&wc);
    }
}

static mut CLASSE_REGISTRADA: bool = false;

/// Calcula alfa (0..255) e a fração de deslocamento (1.0 = totalmente deslocado, 0.0 = na
/// posição de descanso) pro instante atual da animação. Retorna None quando terminou.
fn calcular_animacao(elapsed_ms: u32, hold_ms: u32) -> Option<(u8, f32)> {
    if elapsed_ms < FADE_IN_MS {
        let t = elapsed_ms as f32 / FADE_IN_MS as f32;
        let ease = 1.0 - (1.0 - t).powi(3); // ease-out cubic
        let alpha = (ease * 255.0) as u8;
        Some((alpha, 1.0 - ease))
    } else if elapsed_ms < FADE_IN_MS + hold_ms {
        Some((255, 0.0))
    } else if elapsed_ms < FADE_IN_MS + hold_ms + FADE_OUT_MS {
        let t = (elapsed_ms - FADE_IN_MS - hold_ms) as f32 / FADE_OUT_MS as f32;
        let ease = t * t; // ease-in quadratic
        let alpha = ((1.0 - ease) * 255.0) as u8;
        Some((alpha, 0.0))
    } else {
        None
    }
}

unsafe fn atualizar_frame() {
    // Copiamos os campos necessários (todos tipos Copy) pra variáveis locais antes de
    // eventualmente mutar a estática TOAST — evita manter uma referência viva pra
    // dentro dela enquanto chamamos destruir_toast_atual() (que faz TOAST.take()).
    let (hwnd, hdc_mem, rest_x, rest_y, w, h, inicio_tick, hold_ms, desloc_sinal) =
        match (*std::ptr::addr_of!(TOAST)).as_ref() {
            Some(t) => (
                t.hwnd,
                t.hdc_mem,
                t.rest_x,
                t.rest_y,
                t.w,
                t.h,
                t.inicio_tick,
                t.hold_ms,
                t.desloc_sinal,
            ),
            None => return,
        };

    let agora = GetTickCount();
    let elapsed = agora.wrapping_sub(inicio_tick);

    match calcular_animacao(elapsed, hold_ms) {
        Some((alpha, fracao_deslocamento)) => {
            let deslocamento = SLIDE_PX * fracao_deslocamento * desloc_sinal;
            let pt_dst = POINT {
                x: rest_x,
                y: rest_y + deslocamento as i32,
            };
            // Parado na tela: nada mudou, então não reenvia o bitmap.
            match (*std::ptr::addr_of_mut!(TOAST)).as_mut() {
                Some(t) if t.ultimo != (alpha, pt_dst.y) => t.ultimo = (alpha, pt_dst.y),
                _ => return,
            }
            let sz = SIZE { cx: w, cy: h };
            let pt_src = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: alpha,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let hdc_tela = GetDC(0);
            UpdateLayeredWindow(
                hwnd, hdc_tela, &pt_dst, &sz, hdc_mem, &pt_src, 0, &blend, ULW_ALPHA,
            );
            ReleaseDC(0, hdc_tela);
        }
        None => {
            destruir_toast_atual();
        }
    }
}

unsafe extern "system" fn toast_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_TIMER => {
            atualizar_frame();
            0
        }
        WM_DESTROY => 0,
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Mostra (ou substitui) o toast com o modo informado, usando as preferências salvas.
pub fn mostrar_toast(modo: Modo) {
    let prefs = crate::config::cfg().toast.clone();
    mostrar_toast_com(modo, &prefs);
}

/// Toast de falha: mesma aparência animada, mas com bolinha vermelha e texto de erro —
/// pra não mentir pro usuário que o modo trocou quando o LLT não confirmou.
pub fn mostrar_toast_erro(titulo: &str, subtitulo: &str) {
    let prefs = crate::config::cfg().toast.clone();
    mostrar_conteudo(Conteudo { titulo, subtitulo, destaque: COR_ERRO, modo: None, espera: false }, &prefs);
}

/// Aviso imediato quando o Toolkit está fechado. Fica na tela até o toast seguinte o
/// substituir (ou no máximo 8 s).
pub fn mostrar_toast_abrindo() {
    let mut prefs = crate::config::cfg().toast.clone();
    prefs.duracao_ms = 8000;
    let info = Conteudo {
        titulo: "Abrindo o Legion Toolkit…",
        subtitulo: "A troca acontece em instantes",
        destaque: (100, 116, 139),
        modo: None,
        espera: true,
    };
    mostrar_conteudo(info, &prefs);
}

/// Mostra o toast com preferências específicas, sem depender da config salva — usado pela
/// tela de configurações pra pré-visualizar mudanças antes de salvar.
pub fn mostrar_toast_com(modo: Modo, prefs: &ToastPrefs) {
    mostrar_conteudo(conteudo_modo(modo), prefs);
}

fn indice(modo: Modo) -> usize {
    match modo {
        Modo::Quiet => 0,
        Modo::Balance => 1,
        Modo::Performance => 2,
    }
}

fn conteudo_modo(modo: Modo) -> Conteudo<'static> {
    Conteudo {
        titulo: modo.nome_exibicao(),
        subtitulo: "Modo de energia",
        destaque: modo.cor_destaque(),
        modo: Some(indice(modo)),
        espera: false,
    }
}

/// Toast desenhado sobre um fundo dado, pra pré-visualização das configurações.
/// Devolve (largura, altura, (toast, fundo)) do canvas, já com a margem da sombra.
pub fn previa(modo: Modo, prefs: &ToastPrefs, fundo: fn(i32, i32) -> Vec<u32>) -> (i32, i32, (Canvas, Vec<u32>)) {
    let info = conteudo_modo(modo);
    let (w, h) = tamanho_cartao(&info, prefs);
    let (cw, ch) = (w + MARGIN * 2, h + MARGIN * 2);
    let atras = fundo(cw, ch);
    (cw, ch, (renderizar_toast_conteudo(&info, prefs, w, h, atras.clone()), atras))
}

fn mostrar_conteudo(info: Conteudo, prefs: &ToastPrefs) {
    unsafe {
        destruir_toast_atual();

        let hinstance = GetModuleHandleW(null_mut());
        if !CLASSE_REGISTRADA {
            registrar_classe_toast(hinstance);
            CLASSE_REGISTRADA = true;
        }

        let (card_w, card_h) = tamanho_cartao(&info, prefs);
        let (canvas_w, canvas_h) = (card_w + MARGIN * 2, card_h + MARGIN * 2);

        let mut area: RECT = std::mem::zeroed();
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            &mut area as *mut _ as *mut core::ffi::c_void,
            0,
        );
        // negativo: a margem transparente da sombra pode passar da borda
        const MARGEM_TELA: i32 = DISTANCIA_TELA - MARGIN;
        let (rest_x, rest_y) = match prefs.posicao {
            Posicao::InferiorDireito => (
                area.right - canvas_w - MARGEM_TELA,
                area.bottom - canvas_h - MARGEM_TELA,
            ),
            Posicao::InferiorEsquerdo => (
                area.left + MARGEM_TELA,
                area.bottom - canvas_h - MARGEM_TELA,
            ),
            Posicao::SuperiorDireito => {
                (area.right - canvas_w - MARGEM_TELA, area.top + MARGEM_TELA)
            }
            Posicao::SuperiorEsquerdo => (area.left + MARGEM_TELA, area.top + MARGEM_TELA),
            Posicao::SuperiorCentro => (
                (area.left + area.right) / 2 - canvas_w / 2,
                area.top + MARGEM_TELA,
            ),
            Posicao::InferiorCentro => (
                (area.left + area.right) / 2 - canvas_w / 2,
                area.bottom - canvas_h - MARGEM_TELA,
            ),
        };
        // toasts no topo entram deslizando de cima pra baixo; embaixo, de baixo pra cima.
        let desloc_sinal: f32 = if prefs.posicao.no_topo() { -1.0 } else { 1.0 };

        // O fundo é copiado antes de a janela nova existir.
        let fundo = capturar_tela(rest_x, rest_y, canvas_w, canvas_h);
        let canvas = renderizar_toast_conteudo(&info, prefs, card_w, card_h, fundo);

        let classe = wide(TOAST_CLASS);
        let titulo = wide("");
        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            classe.as_ptr(),
            titulo.as_ptr(),
            WS_POPUP as u32,
            rest_x,
            rest_y + (SLIDE_PX * desloc_sinal) as i32,
            canvas_w,
            canvas_h,
            0,
            0,
            hinstance,
            null_mut(),
        );

        let hdc_tela = GetDC(0);
        let hdc_mem = CreateCompatibleDC(hdc_tela);

        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = canvas_w;
        bmi.bmiHeader.biHeight = -canvas_h;
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB as u32;

        let mut bits: *mut core::ffi::c_void = null_mut();
        let hbitmap = CreateDIBSection(hdc_mem, &bmi, DIB_RGB_COLORS, &mut bits, 0, 0);
        let total = (canvas_w * canvas_h) as usize;
        std::ptr::copy_nonoverlapping(canvas.px.as_ptr(), bits as *mut u32, total);

        let old_bmp = SelectObject(hdc_mem, hbitmap);
        ReleaseDC(0, hdc_tela);

        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        SetTimer(hwnd, 1, TICK_MS, None);

        TOAST = Some(EstadoToast {
            hwnd,
            hdc_mem,
            hbitmap,
            hdc_mem_old_bmp: old_bmp,
            inicio_tick: GetTickCount(),
            rest_x,
            rest_y,
            w: canvas_w,
            h: canvas_h,
            hold_ms: prefs.duracao_ms,
            desloc_sinal,
            ultimo: (0, i32::MIN),
        });

        atualizar_frame();
    }
}

// -------------------------------------------------------------------------------------------
// Ícone da bandeja: o medidor do toast, na cor do modo atual
// -------------------------------------------------------------------------------------------

pub fn criar_icone_bandeja(modo: Modo) -> HICON {
    const S: i32 = 32;
    let mut c = Canvas::new(S, S);
    let cor = modo.cor_destaque();
    let cx = S as f32 / 2.0;
    let cy = S as f32 / 2.0;

    // mesmo ícone do toast: quadrado na cor do modo com o medidor branco
    desenhar_quadrado_modo(&mut c, cx, cy, 16.0, 8.0, cor);
    desenhar_glifo(&mut c, cx, cy, Some(indice(modo)), (255, 255, 255), 1.45, 1.35);

    unsafe {
        let hdc_tela = GetDC(0);
        let hdc_mem = CreateCompatibleDC(hdc_tela);

        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = S;
        bmi.bmiHeader.biHeight = -S;
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB as u32;

        let mut bits: *mut core::ffi::c_void = null_mut();
        let hbm_color = CreateDIBSection(hdc_mem, &bmi, DIB_RGB_COLORS, &mut bits, 0, 0);
        std::ptr::copy_nonoverlapping(c.px.as_ptr(), bits as *mut u32, (S * S) as usize);
        DeleteDC(hdc_mem);
        ReleaseDC(0, hdc_tela);

        // Máscara AND monocromática: toda zero (opaca), já que o canal alfa do bitmap
        // colorido é quem manda (convenção padrão do Windows pra ícones 32bpp com alfa real).
        // O stride de um bitmap 1bpp é alinhado em words (2 bytes).
        let stride = (((S + 15) / 16) * 2) as usize;
        let mask_bits = vec![0u8; stride * S as usize];
        let hbm_mask = CreateBitmap(S, S, 1, 1, mask_bits.as_ptr() as *const core::ffi::c_void);

        let icon_info = ICONINFO {
            fIcon: 1,
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: hbm_mask,
            hbmColor: hbm_color,
        };
        let hicon = CreateIconIndirect(&icon_info);

        DeleteObject(hbm_color);
        DeleteObject(hbm_mask);

        hicon
    }
}
