//! User-initiated seed paste only. Never polls, writes or clears the system clipboard.
use dodged_wallet::SecretString;

fn normalize_phrase(value: SecretString) -> Result<SecretString, String> {
    let words: Vec<_> = value.expose().split_whitespace().collect();
    if !matches!(words.len(), 12 | 24)
        || words
            .iter()
            .any(|word| word.len() > 16 || !word.bytes().all(|byte| byte.is_ascii_alphabetic()))
    {
        return Err("В буфере должна быть seed-фраза из 12 или 24 английских слов. Можно также вставить её через Ctrl+V.".to_owned());
    }
    let mut normalized = words.join(" ");
    normalized.make_ascii_lowercase();
    Ok(SecretString::new(normalized))
}

pub fn read_seed_phrase() -> Result<SecretString, String> {
    use windows_sys::Win32::{
        Foundation::HGLOBAL,
        System::{
            DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard},
            Memory::{GlobalLock, GlobalSize, GlobalUnlock},
        },
    };

    struct ClipboardGuard;
    impl Drop for ClipboardGuard {
        fn drop(&mut self) {
            unsafe {
                CloseClipboard();
            }
        }
    }
    struct LockGuard(HGLOBAL);
    impl Drop for LockGuard {
        fn drop(&mut self) {
            unsafe {
                GlobalUnlock(self.0);
            }
        }
    }

    // Open with no owner window: we read CF_UNICODETEXT (13), never set data.
    if unsafe { OpenClipboard(std::ptr::null_mut()) } == 0 {
        return Err(
            "Буфер обмена занят. Нажмите «Вставить фразу» ещё раз или используйте Ctrl+V."
                .to_owned(),
        );
    }
    let _clipboard = ClipboardGuard;
    let handle = unsafe { GetClipboardData(13) };
    if handle.is_null() {
        return Err(
            "В буфере обмена нет текста. Скопируйте seed-фразу и повторите вставку.".to_owned(),
        );
    }
    let size = unsafe { GlobalSize(handle) };
    if !(2..=8192).contains(&size) || size % 2 != 0 {
        return Err("Текст в буфере слишком длинный. Скопируйте только seed-фразу.".to_owned());
    }
    let pointer = unsafe { GlobalLock(handle) } as *const u16;
    if pointer.is_null() {
        return Err("Не удалось прочитать буфер обмена. Используйте Ctrl+V.".to_owned());
    }
    let _lock = LockGuard(handle);
    // The clipboard and allocation remain locked throughout this bounded read.
    let units = unsafe { std::slice::from_raw_parts(pointer, (size / 2).min(1025)) };
    let end = units
        .iter()
        .position(|unit| *unit == 0)
        .ok_or_else(|| "Скопируйте только seed-фразу из 12 или 24 слов.".to_owned())?;
    let phrase = String::from_utf16(&units[..end])
        .map(SecretString::new)
        .map_err(|_| "Не удалось прочитать текст seed-фразы.".to_owned())?;
    normalize_phrase(phrase)
}

#[cfg(test)]
mod tests {
    use super::*;
    // Public BIP39 test vector only; these tests never access the clipboard.
    #[test]
    fn normalizes_uppercase_and_line_breaks_for_paste() {
        let text = format!(" {} ABOUT \r\n", "ABANDON\r\n\t".repeat(11));
        let result = normalize_phrase(SecretString::new(text)).unwrap();
        assert_eq!(result.expose(), format!("{}about", "abandon ".repeat(11)));
    }
    #[test]
    fn accepts_24_words_and_rejects_unrelated_clipboard_text() {
        assert!(normalize_phrase(SecretString::new("abandon ".repeat(24))).is_ok());
        for text in [
            "",
            "clipboard",
            "https://example.com",
            "abandon abandon",
            "1. abandon",
        ] {
            assert!(normalize_phrase(SecretString::new(text.to_owned())).is_err());
        }
    }
}
