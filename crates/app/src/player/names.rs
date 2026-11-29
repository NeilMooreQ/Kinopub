//! Names for the menus: a voice, a language.
/// `.../master-v1a1.m3u8?...` with another voice.
pub(super) fn with_voice(url: &str, voice: i32) -> String {
    let Some(at) = url.find("/master-v") else { return url.to_string() };
    let rest = &url[at + "/master-v".len()..];
    let Some(dot) = rest.find(".m3u8") else { return url.to_string() };
    let name = &rest[..dot];
    let video = name.split('a').next().unwrap_or("1");
    format!("{}/master-v{video}a{voice}{}", &url[..at], &rest[dot..])
}

pub(super) fn voice_name(a: &kinopub_core::Audio) -> String {
    let who = a.author.as_ref().map(|x| x.title.clone()).filter(|s| !s.is_empty());
    let kind = a.kind.as_ref().map(|x| x.title.clone()).filter(|s| !s.is_empty());
    let mut s = match (kind, who) {
        (Some(k), Some(w)) => format!("{w} · {k}"),
        (k, w) => w.or(k).unwrap_or_else(|| lang_name(&a.lang)),
    };
    if a.lang != "rus" && !a.lang.is_empty() {
        s += &format!(" ({})", lang_name(&a.lang));
    }
    if a.channels >= 6 {
        s += " · 5.1";
    }
    s
}

pub(super) fn split(t: &str) -> (String, String) {
    match t.split_once(" / ") {
        Some((a, b)) => (a.trim().into(), b.trim().into()),
        None => (t.trim().into(), String::new()),
    }
}

/// «rus» → «Русский».
pub fn lang_name(code: &str) -> String {
    match code {
        "rus" | "ru" => "Русский",
        "eng" | "en" => "Английский",
        "ukr" | "uk" => "Украинский",
        "jpn" | "ja" => "Японский",
        "kor" | "ko" => "Корейский",
        "fra" | "fre" | "fr" => "Французский",
        "deu" | "ger" | "de" => "Немецкий",
        "spa" | "es" => "Испанский",
        "ita" | "it" => "Итальянский",
        "por" | "pt" => "Португальский",
        "chi" | "zho" | "zh" => "Китайский",
        "gre" | "ell" | "el" => "Греческий",
        "dan" | "da" => "Датский",
        "cze" | "ces" | "cs" => "Чешский",
        "slo" | "slk" | "sk" => "Словацкий",
        "slv" | "sl" => "Словенский",
        "hun" | "hu" => "Венгерский",
        "pol" | "pl" => "Польский",
        "swe" | "sv" => "Шведский",
        "nor" | "nob" | "no" => "Норвежский",
        "fin" | "fi" => "Финский",
        "dut" | "nld" | "nl" => "Нидерландский",
        "tur" | "tr" => "Турецкий",
        "rum" | "ron" | "ro" => "Румынский",
        "bul" | "bg" => "Болгарский",
        "srp" | "sr" => "Сербский",
        "hrv" | "hr" => "Хорватский",
        "lit" | "lt" => "Литовский",
        "lav" | "lv" => "Латышский",
        "est" | "et" => "Эстонский",
        "mac" | "mkd" | "mk" => "Македонский",
        "ice" | "isl" | "is" => "Исландский",
        "heb" | "he" => "Иврит",
        "ara" | "ar" => "Арабский",
        "hin" | "hi" => "Хинди",
        "tha" | "th" => "Тайский",
        "vie" | "vi" => "Вьетнамский",
        "ind" | "id" => "Индонезийский",
        "may" | "msa" | "ms" => "Малайский",
        "kaz" | "kk" => "Казахский",
        "geo" | "kat" | "ka" => "Грузинский",
        "arm" | "hye" | "hy" => "Армянский",
        "bel" | "be" => "Белорусский",
        "" => "Без названия",
        other => return other.to_string(),
    }
    .into()
}
