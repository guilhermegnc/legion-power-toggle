// Pequenas funções auxiliares compartilhadas pelos outros módulos.

/// Converte uma &str Rust em um buffer UTF-16 terminado em nulo,
/// pronto pra ser usado nas APIs *W do Win32.
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

