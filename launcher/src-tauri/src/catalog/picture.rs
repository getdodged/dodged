//! The one rule of pictures in main (policy §8): what a picture is and how
//! many pixels it may have — `dodged_package::image_type`; how many bytes
//! each kind the window sends may have — [`Picture`], the same table as
//! `pageImage.ts` (`PICTURES`) in the window.

/// Picture `bytes` as the window gets it: a `data:` URL of its type, if it
/// is a picture to show at all (`dodged_package::image_type`: a still PNG,
/// JPEG or WebP within its pixels).
pub(crate) fn data_url(bytes: &[u8]) -> Option<String> {
    use base64::Engine;
    let kind = dodged_package::image_type(bytes)?;
    let data = base64::engine::general_purpose::STANDARD.encode(bytes);
    Some(format!("data:image/{kind};base64,{data}"))
}

/// The kinds of picture the window sends, each with its most bytes (policy
/// §8). The window encodes to the same table (`pageImage.ts`, `PICTURES`).
#[derive(Clone, Copy, Debug)]
pub(crate) enum Picture {
    Cover,
    Header,
    Hero,
    Screenshot,
    Avatar,
}

impl Picture {
    fn rule(self) -> (u64, &'static str) {
        const KIB: u64 = 1024;
        match self {
            Picture::Cover => (256 * KIB, "Обложка"),
            Picture::Header => (256 * KIB, "Баннер"),
            Picture::Hero => (dodged_package::MAX_IMAGE_BYTES, "Фон страницы"),
            Picture::Screenshot => (512 * KIB, "Скриншот"),
            Picture::Avatar => (64 * KIB, "Аватар"),
        }
    }

    /// A picture of this kind the window sends in base64, checked anew: a
    /// still WebP or JPEG (the two types the window encodes to) within the
    /// pixels of any picture and the bytes of its kind.
    pub(crate) fn received(self, base64: &str) -> Result<Vec<u8>, String> {
        use base64::Engine;
        let (limit, what) = self.rule();
        let kib = limit / 1024;
        let too_large = || format!("Картинка «{what}» больше {kib} КиБ: лаунчер её не берёт.");
        // Four characters of base64 carry three bytes.
        if base64.len() as u64 > limit.div_ceil(3) * 4 {
            return Err(too_large());
        }
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(base64)
            .map_err(|_| "Картинка не дошла целой: выберите её ещё раз.")?;
        if !matches!(dodged_package::image_type(&bytes), Some("webp" | "jpeg")) {
            return Err(
                "Картинка не принята: лаунчер берёт только WebP и JPEG, которые сжал сам.".into(),
            );
        }
        if bytes.len() as u64 > limit {
            return Err(too_large());
        }
        Ok(bytes)
    }
}
