//! Zero-dependency pure-Rust 2FA / OTP code extractor for incoming notifications.
//!
//! Designed for high precision and low false-positive rates across Italian and English
//! banking, SMS, authenticator, and messaging notifications.

/// Maximum UTF-8 bytes inspected from `title` or `body` (anti-DoS bound).
const MAX_OTP_FIELD_BYTES: usize = 2048;
/// Maximum UTF-8 bytes inspected from `app_name` (anti-DoS bound).
const MAX_OTP_APP_NAME_BYTES: usize = 128;
/// Maximum keyword spans collected per notification (prevents quadratic blow-up).
const MAX_OTP_KEYWORD_SPANS: usize = 64;
/// Maximum numeric OTP candidates collected per notification.
const MAX_OTP_CANDIDATES: usize = 64;

fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Keywords that require non-alphanumeric boundaries on BOTH sides (short abbreviations / phrases).
const EXACT_BOUNDARY_KEYWORDS: &[&str] = &["otp", "2fa", "mfa", "totp", "pin di"];

/// Keywords that require a non-alphanumeric boundary at the start (prefix-safe for inflections
/// such as `confirm`/`confirmed`/`confirmation` or `verifica`/`verificare`).
const PREFIX_BOUNDARY_KEYWORDS: &[&str] = &[
    "passcode",
    "verification",
    "verify",
    "security code",
    "login code",
    "one-time",
    "one time",
    "auth code",
    "authentication",
    "confirm",
    "codice",
    "verifica",
    "sicurezza",
    "accesso",
    "autenticazione",
    "conferma",
    "monouso",
    "secret code",
    "sign-in code",
    "sign in code",
    "signin code",
];

/// Explicit labels that allow a bare 4-digit year (`1900..=2099`) when immediately preceding it.
const EXPLICIT_YEAR_OTP_LABELS: &[&str] = &["code", "codice", "pin", "otp"];

/// Connector words permitted between an explicit OTP label and a 4-digit year (e.g. `"code is 2026"`).
const YEAR_CONNECTOR_WORDS: &[&str] = &["is", "è", "e'", "e", "nr", "no", "n", "num"];

/// Currency words that reject an immediately adjacent numeric token.
const CURRENCY_WORDS: &[&str] = &["eur", "usd", "gbp", "chf", "euro", "euros", "dollars"];

/// Phone/contact labels that reject an immediately following numeric token.
const PHONE_LABEL_WORDS: &[&str] = &[
    "tel",
    "telefono",
    "cell",
    "cellulare",
    "phone",
    "fax",
    "chiama",
    "call",
];

#[derive(Debug, Clone)]
struct OtpCandidate {
    code: String,
    start: usize,
    end: usize,
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric()
}

fn has_start_boundary(text: &str, start: usize) -> bool {
    text[..start]
        .chars()
        .next_back()
        .is_none_or(|c| !is_word_char(c))
}

fn has_end_boundary(text: &str, end: usize) -> bool {
    text[end..].chars().next().is_none_or(|c| !is_word_char(c))
}

fn collect_keyword_spans(lower_text: &str) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    for &kw in EXACT_BOUNDARY_KEYWORDS {
        let mut offset = 0;
        while let Some(rel) = lower_text[offset..].find(kw) {
            let start = offset + rel;
            let end = start + kw.len();
            if has_start_boundary(lower_text, start) && has_end_boundary(lower_text, end) {
                spans.push((start, end));
                if spans.len() >= MAX_OTP_KEYWORD_SPANS {
                    return spans;
                }
            }
            offset = start + kw.len();
        }
    }
    for &kw in PREFIX_BOUNDARY_KEYWORDS {
        let mut offset = 0;
        while let Some(rel) = lower_text[offset..].find(kw) {
            let start = offset + rel;
            let end = start + kw.len();
            if has_start_boundary(lower_text, start) {
                spans.push((start, end));
                if spans.len() >= MAX_OTP_KEYWORD_SPANS {
                    return spans;
                }
            }
            offset = start + kw.len();
        }
    }
    spans
}

fn has_any_keyword(lower_text: &str) -> bool {
    for &kw in EXACT_BOUNDARY_KEYWORDS {
        let mut offset = 0;
        while let Some(rel) = lower_text[offset..].find(kw) {
            let start = offset + rel;
            let end = start + kw.len();
            if has_start_boundary(lower_text, start) && has_end_boundary(lower_text, end) {
                return true;
            }
            offset = start + kw.len();
        }
    }
    for &kw in PREFIX_BOUNDARY_KEYWORDS {
        let mut offset = 0;
        while let Some(rel) = lower_text[offset..].find(kw) {
            let start = offset + rel;
            if has_start_boundary(lower_text, start) {
                return true;
            }
            offset = start + kw.len();
        }
    }
    false
}

/// Returns the whitespace-delimited token slice enclosing `start..end`.
fn enclosing_ws_token(text: &str, start: usize, end: usize) -> &str {
    let tok_start = text[..start]
        .rfind(char::is_whitespace)
        .map_or(0, |idx| idx + text[idx..].chars().next().map_or(1, char::len_utf8));
    let tok_end = text[end..]
        .find(char::is_whitespace)
        .map_or(text.len(), |rel| end + rel);
    &text[tok_start..tok_end]
}

fn is_inside_url_or_email(text: &str, start: usize, end: usize) -> bool {
    let token = enclosing_ws_token(text, start, end);
    if token.contains("http://")
        || token.contains("https://")
        || token.contains("www.")
        || token.contains("://")
        || token.contains('@')
    {
        return true;
    }
    // Reject bare domain/path tokens like `bank.example.com/verify/123456`.
    if let Some((before_slash, after_slash)) = token.split_once('/') {
        let clean_host = before_slash.trim_start_matches(['(', '[', '<', '"', '\'']);
        if clean_host.contains('.')
            && clean_host.chars().any(|c| c.is_ascii_alphabetic())
            && !after_slash.is_empty()
        {
            return true;
        }
    }
    false
}

fn is_currency_symbol(c: char) -> bool {
    matches!(c, '$' | '€' | '£')
}

/// Extracts the immediately preceding alphanumeric word before `pos` (ignoring whitespace and
/// light punctuation like `:` or `.`).
fn prev_word(text: &str, pos: usize) -> Option<&str> {
    let trimmed = text[..pos].trim_end_matches(|c: char| {
        c.is_whitespace() || matches!(c, ':' | '.' | '-' | '(' | '[')
    });
    if trimmed.is_empty() {
        return None;
    }
    let word_start = trimmed
        .rfind(|c: char| !c.is_alphanumeric() && c != '\'')
        .map_or(0, |idx| {
            idx + trimmed[idx..].chars().next().map_or(1, char::len_utf8)
        });
    let word = &trimmed[word_start..];
    (!word.is_empty()).then_some(word)
}

/// Extracts the immediately following alphanumeric word after `pos` (ignoring whitespace).
fn next_word(text: &str, pos: usize) -> Option<&str> {
    let trimmed = text[pos..].trim_start_matches(char::is_whitespace);
    if trimmed.is_empty() {
        return None;
    }
    let word_end = trimmed
        .find(|c: char| !c.is_alphanumeric())
        .unwrap_or(trimmed.len());
    let word = &trimmed[..word_end];
    (!word.is_empty()).then_some(word)
}

fn is_currency_or_decimal(text: &str, start: usize, end: usize) -> bool {
    let before = &text[..start];
    let after = &text[end..];

    // Decimal fraction or grouped amount: `1234.56`, `1234,56`, `12.3456`, `1,2345`.
    if let Some(first_after) = after.chars().next() {
        if matches!(first_after, '.' | ',') {
            if let Some(second_after) = after[first_after.len_utf8()..].chars().next() {
                if second_after.is_ascii_digit() {
                    return true;
                }
            }
        }
    }
    if let Some(last_before) = before.chars().next_back() {
        if matches!(last_before, '.' | ',') {
            let before_sep = &before[..before.len() - last_before.len_utf8()];
            if before_sep
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_digit())
            {
                return true;
            }
        }
    }

    // Immediate or space-separated currency symbol before or after (`$1234`, `€ 1234`, `1234 €`).
    if before
        .trim_end_matches(char::is_whitespace)
        .chars()
        .next_back()
        .is_some_and(is_currency_symbol)
    {
        return true;
    }
    if after
        .trim_start_matches(char::is_whitespace)
        .chars()
        .next()
        .is_some_and(is_currency_symbol)
    {
        return true;
    }

    // Currency code word immediately before or after (`EUR 1234`, `1234 USD`).
    if prev_word(text, start).is_some_and(|w| CURRENCY_WORDS.contains(&w)) {
        return true;
    }
    if next_word(text, end).is_some_and(|w| CURRENCY_WORDS.contains(&w)) {
        return true;
    }

    false
}

fn is_time_or_date(text: &str, start: usize, end: usize) -> bool {
    let before = &text[..start];
    let after = &text[end..];

    // Time (`12:3456`, `1234:56`). Notice `"codice:123456"` has a letter before `:`, NOT a digit.
    if let Some(':') = before.chars().next_back() {
        let before_colon = &before[..before.len() - 1];
        if before_colon
            .chars()
            .next_back()
            .is_some_and(|c| c.is_ascii_digit())
        {
            return true;
        }
    }
    if let Some(':') = after.chars().next() {
        if after[1..].chars().next().is_some_and(|c| c.is_ascii_digit()) {
            return true;
        }
    }

    // Date (`2026-12-30`, `30/12/2026`, `30.12.2026`, `12-2026`).
    // Notice `"G-482910"` has a letter `'G'` before `'-'`, NOT a digit.
    if let Some(sep) = before.chars().next_back() {
        if matches!(sep, '-' | '/' | '.') {
            let before_sep = &before[..before.len() - sep.len_utf8()];
            if before_sep
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_digit())
            {
                return true;
            }
        }
    }
    if let Some(sep) = after.chars().next() {
        if matches!(sep, '-' | '/' | '.')
            && after[sep.len_utf8()..]
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_digit())
        {
            return true;
        }
    }

    false
}

fn is_phone_context(text: &str, start: usize, end: usize, digits: &str) -> bool {
    let before = &text[..start];
    let after = &text[end..];

    // Direct international prefix (`+391234`, `+123456`, `00391234`).
    if before.ends_with('+') {
        return true;
    }
    if digits.len() >= 7 && digits.starts_with("0039") {
        return true;
    }

    // Check immediately preceding token separated only by space/hyphen/parenthesis.
    let before_ws = before.trim_end_matches([' ', '\t', '-', ')']);
    if !before_ws.is_empty() && before_ws.len() < before.len() {
        let sep = &before[before_ws.len()..];
        let only_phone_sep = sep
            .chars()
            .all(|c| matches!(c, ' ' | '\t' | '-' | ')'));
        if only_phone_sep {
            let prev_tok_start = before_ws
                .rfind(char::is_whitespace)
                .map_or(0, |idx| {
                    idx + before_ws[idx..].chars().next().map_or(1, char::len_utf8)
                });
            let prev_tok = before_ws[prev_tok_start..].trim_start_matches('(');
            // Preceded by `+39`, `+1`, `0039`, or a pure digit group like `02`, `347`, `800`.
            if let Some(rest) = prev_tok.strip_prefix('+') {
                if !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit() || b == b'-') {
                    return true;
                }
            }
            if prev_tok.len() >= 2 && prev_tok.bytes().all(|b| b.is_ascii_digit()) {
                return true;
            }
        }
    }

    // Check immediately following pure digit group separated only by space/hyphen
    // (e.g. `800 123456`, `1234-5678`, `333 456 7890`, `0039 02 12345678`), without falsely
    // rejecting durations like `"482910 5m"` or `"482910 - 15 min"`.
    let after_sep = after.trim_start_matches([' ', '\t', '-']);
    if after_sep.len() < after.len() {
        let next_tok_end = after_sep
            .find(|c: char| !c.is_alphanumeric())
            .unwrap_or(after_sep.len());
        let next_tok = &after_sep[..next_tok_end];
        if next_tok.bytes().all(|b| b.is_ascii_digit()) {
            if next_tok.len() >= 3 {
                return true;
            }
            if next_tok.len() == 2 {
                let tail = after_sep[next_tok_end..].trim_start_matches([' ', '\t', '-']);
                let has_third_digit_group =
                    tail.bytes().next().is_some_and(|b| b.is_ascii_digit());
                if digits.starts_with("00") || has_third_digit_group {
                    return true;
                }
            }
        }
    }

    // Immediately preceded by an explicit phone label (`tel: 12345678`, `chiama 80012345`).
    if let Some(w) = prev_word(text, start) {
        if PHONE_LABEL_WORDS.contains(&w) {
            return true;
        }
    }

    false
}

/// Checks whether a 4-digit year (`1900..=2099`) is explicitly preceded by `code`/`codice`/`pin`/`otp`
/// (with optional punctuation and at most one short connector like `is`/`è`).
fn is_explicitly_labeled_year_otp(text: &str, start: usize) -> bool {
    let before = text[..start].trim_end_matches(|c: char| {
        c.is_whitespace() || matches!(c, ':' | '-' | '#' | '=' | '(' | '[' | '"' | '\'')
    });
    if before.is_empty() {
        return false;
    }
    let w1_start = before
        .rfind(|c: char| !c.is_alphanumeric() && c != '\'')
        .map_or(0, |idx| {
            idx + before[idx..].chars().next().map_or(1, char::len_utf8)
        });
    let w1 = &before[w1_start..];
    if EXPLICIT_YEAR_OTP_LABELS.contains(&w1) {
        return true;
    }
    if YEAR_CONNECTOR_WORDS.contains(&w1) {
        let before_w1 = before[..w1_start].trim_end_matches(|c: char| {
            c.is_whitespace() || matches!(c, ':' | '-' | '#' | '=')
        });
        if !before_w1.is_empty() {
            let w2_start = before_w1
                .rfind(|c: char| !c.is_alphanumeric() && c != '\'')
                .map_or(0, |idx| {
                    idx + before_w1[idx..].chars().next().map_or(1, char::len_utf8)
                });
            let w2 = &before_w1[w2_start..];
            return EXPLICIT_YEAR_OTP_LABELS.contains(&w2);
        }
    }
    false
}

fn is_bare_year_false_positive(text: &str, start: usize, digits: &str) -> bool {
    if digits.len() != 4 {
        return false;
    }
    let Ok(year) = digits.parse::<u16>() else {
        return false;
    };
    if !(1900..=2099).contains(&year) {
        return false;
    }
    !is_explicitly_labeled_year_otp(text, start)
}

fn is_touching_letters(text: &str, start: usize, end: usize) -> bool {
    if text[..start]
        .chars()
        .next_back()
        .is_some_and(char::is_alphabetic)
    {
        return true;
    }
    if text[end..].chars().next().is_some_and(char::is_alphabetic) {
        return true;
    }
    false
}

fn extract_candidates(lower_search: &str) -> Vec<OtpCandidate> {
    let bytes = lower_search.as_bytes();
    let len = bytes.len();
    let mut candidates = Vec::new();
    let mut i = 0usize;

    while i < len {
        if !bytes[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        let start = i;
        while i < len && bytes[i].is_ascii_digit() {
            i += 1;
        }
        let end = i;
        let run_len = end - start;

        // Handle 6-digit split codes (`XXX-XXX` or `XXX XXX`) into normalized `XXXXXX`.
        if run_len == 3 && end + 4 <= len && matches!(bytes[end], b'-' | b' ') {
            let p2_start = end + 1;
            let mut p2_end = p2_start;
            while p2_end < len && bytes[p2_end].is_ascii_digit() {
                p2_end += 1;
            }
            if p2_end - p2_start == 3 {
                let mut combined = String::with_capacity(6);
                combined.push_str(&lower_search[start..end]);
                combined.push_str(&lower_search[p2_start..p2_end]);
                if is_valid_candidate(lower_search, start, p2_end, &combined) {
                    candidates.push(OtpCandidate {
                        code: combined,
                        start,
                        end: p2_end,
                    });
                    if candidates.len() >= MAX_OTP_CANDIDATES {
                        break;
                    }
                }
                i = p2_end;
                continue;
            }
        }

        if (4..=8).contains(&run_len) {
            let digits = &lower_search[start..end];
            if is_valid_candidate(lower_search, start, end, digits) {
                candidates.push(OtpCandidate {
                    code: digits.to_owned(),
                    start,
                    end,
                });
                if candidates.len() >= MAX_OTP_CANDIDATES {
                    break;
                }
            }
        }
    }

    candidates
}

fn is_valid_candidate(text: &str, start: usize, end: usize, digits: &str) -> bool {
    if is_touching_letters(text, start, end) {
        return false;
    }
    if is_inside_url_or_email(text, start, end) {
        return false;
    }
    if is_currency_or_decimal(text, start, end) {
        return false;
    }
    if is_time_or_date(text, start, end) {
        return false;
    }
    if is_phone_context(text, start, end, digits) {
        return false;
    }
    if is_bare_year_false_positive(text, start, digits) {
        return false;
    }
    true
}

fn min_keyword_distance(cand: &OtpCandidate, kw_spans: &[(usize, usize)]) -> (usize, bool) {
    let mut best_dist = usize::MAX;
    let mut best_after = false;
    for &(kw_start, kw_end) in kw_spans {
        let (dist, is_after) = if cand.start >= kw_end {
            (cand.start - kw_end, true)
        } else if kw_start >= cand.end {
            (kw_start - cand.end, false)
        } else {
            (0, true)
        };
        if dist < best_dist || (dist == best_dist && is_after && !best_after) {
            best_dist = dist;
            best_after = is_after;
        }
    }
    (best_dist, best_after)
}

/// Extracts a 4-to-8-digit 2FA/OTP verification code from a notification's `title`, `body`,
/// and `app_name`, returning `None` unless a strong IT/EN OTP keyword is present and a
/// high-confidence code candidate survives false-positive filtering.
///
/// Split 6-digit codes (`123-456`, `123 456`) are normalized to `123456`.
pub fn extract_otp_code(title: &str, body: &str, app_name: &str) -> Option<String> {
    let bounded_title = truncate_utf8(title, MAX_OTP_FIELD_BYTES);
    let bounded_body = truncate_utf8(body, MAX_OTP_FIELD_BYTES);
    let lower_search = format!(
        "{}\n{}",
        bounded_title.to_lowercase(),
        bounded_body.to_lowercase()
    );
    let kw_spans = collect_keyword_spans(&lower_search);

    if kw_spans.is_empty() {
        let lower_app = truncate_utf8(app_name, MAX_OTP_APP_NAME_BYTES).to_lowercase();
        if !has_any_keyword(&lower_app) {
            return None;
        }
    }

    let candidates = extract_candidates(&lower_search);
    if candidates.is_empty() {
        return None;
    }

    candidates
        .into_iter()
        .min_by_key(|cand| {
            let not_six = cand.code.len() != 6;
            let (dist, is_after) = min_keyword_distance(cand, &kw_spans);
            (not_six, dist, !is_after, cand.start)
        })
        .map(|cand| cand.code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn huge_repetitive_input_is_bounded_and_utf8_safe() {
        let huge = format!("🔐 {}", "otp 123456 ".repeat(50_000));
        assert_eq!(
            extract_otp_code("Sicurezza 🔒", &huge, "Auth"),
            Some("123456".to_owned())
        );
        // Multi-byte boundary truncation right across 4-byte emoji never panics.
        let emoji_flood = "🔑".repeat(600);
        assert_eq!(extract_otp_code(&emoji_flood, &emoji_flood, &emoji_flood), None);
    }

    #[test]
    fn italian_bank_sms_extracts_six_digit_code() {
        assert_eq!(
            extract_otp_code(
                "Intesa Sanpaolo",
                "Il tuo codice O-Key SMS di conferma operazione è 482910. Non comunicarlo a nessuno.",
                "Messaggi"
            ),
            Some("482910".to_owned())
        );
    }

    #[test]
    fn italian_bank_sms_ignores_currency_amount_and_extracts_otp() {
        assert_eq!(
            extract_otp_code(
                "UniCredit",
                "Autorizza pagamento di € 1250,00 con codice di sicurezza 739104 entro 5 minuti.",
                "SMS"
            ),
            Some("739104".to_owned())
        );
    }

    #[test]
    fn google_g_prefix_verification_code() {
        assert_eq!(
            extract_otp_code(
                "Google",
                "G-849201 is your Google verification code.",
                "Messages"
            ),
            Some("849201".to_owned())
        );
    }

    #[test]
    fn github_and_steam_2fa_codes() {
        assert_eq!(
            extract_otp_code(
                "GitHub",
                "Your authentication code is 918273. It expires in 15 minutes.",
                "GitHub"
            ),
            Some("918273".to_owned())
        );
        assert_eq!(
            extract_otp_code(
                "Steam Guard",
                "Your Steam sign-in code is 58291",
                "Steam"
            ),
            Some("58291".to_owned())
        );
    }

    #[test]
    fn whatsapp_and_telegram_split_codes_normalized() {
        assert_eq!(
            extract_otp_code(
                "WhatsApp",
                "Codice WhatsApp: 123-456. Non condividere questo codice con nessuno.",
                "WhatsApp"
            ),
            Some("123456".to_owned())
        );
        assert_eq!(
            extract_otp_code(
                "Telegram",
                "Telegram login code: 456 789. Do not give this code to anyone.",
                "Telegram"
            ),
            Some("456789".to_owned())
        );
    }

    #[test]
    fn eight_digit_one_time_passcode_and_keyword_in_app_name() {
        assert_eq!(
            extract_otp_code(
                "Account Alert",
                "Your one-time passcode is 84729104.",
                "Mail"
            ),
            Some("84729104".to_owned())
        );
        assert_eq!(
            extract_otp_code("Nuovo accesso", "Usa 604921", "Verifica 2FA"),
            Some("604921".to_owned())
        );
    }

    #[test]
    fn prefers_six_digit_code_or_closest_to_keyword() {
        assert_eq!(
            extract_otp_code(
                "Ordine #4412",
                "Conferma ordine #4412: inserisci il codice di verifica 839201.",
                "Shop"
            ),
            Some("839201".to_owned())
        );
        assert_eq!(
            extract_otp_code(
                "Supporto",
                "Ticket 4412 aperto: il tuo codice OTP è 9182.",
                "Mail"
            ),
            Some("9182".to_owned())
        );
    }

    #[test]
    fn bare_four_digit_year_rejected_unless_explicitly_labeled() {
        assert_eq!(
            extract_otp_code(
                "Verifica account",
                "Verifica il tuo account Velox © 2026 prima di continuare.",
                "Mail"
            ),
            None
        );
        assert_eq!(
            extract_otp_code(
                "Sicurezza",
                "Il tuo codice è 2026, inseriscilo nell'app.",
                "SMS"
            ),
            Some("2026".to_owned())
        );
        assert_eq!(
            extract_otp_code("Auth", "Your PIN: 1999 (one-time)", "SMS"),
            Some("1999".to_owned())
        );
    }

    #[test]
    fn rejects_prices_and_decimals() {
        assert_eq!(
            extract_otp_code(
                "Conferma pagamento",
                "Hai speso $1299.99 USD presso Store.",
                "Banca"
            ),
            None
        );
        assert_eq!(
            extract_otp_code(
                "Conferma bonifico",
                "Importo addebitato: 1500 EUR (€ 2450,50 saldo residuo).",
                "Banca"
            ),
            None
        );
        assert_eq!(
            extract_otp_code(
                "Payment confirmation",
                "Total charged £4200 to your card.",
                "Bank"
            ),
            None
        );
    }

    #[test]
    fn rejects_dates_and_times() {
        assert_eq!(
            extract_otp_code(
                "Conferma appuntamento",
                "Prenotazione confermata per il 2026-12-30 alle 14:30:00.",
                "Calendario"
            ),
            None
        );
        assert_eq!(
            extract_otp_code(
                "Verifica scadenza",
                "Documento valido fino al 30/12/2026 ore 12:34.",
                "Poste"
            ),
            None
        );
    }

    #[test]
    fn rejects_phone_numbers_and_long_digit_runs() {
        assert_eq!(
            extract_otp_code(
                "Verifica identità",
                "Chiama +39 347 1234567 oppure 0039 02 12345678 per supporto.",
                "Banca"
            ),
            None
        );
        assert_eq!(
            extract_otp_code(
                "Sicurezza",
                "Numero verde 800 123 4567 o pratica 123456789.",
                "Banca"
            ),
            None
        );
    }

    #[test]
    fn rejects_urls_and_emails() {
        assert_eq!(
            extract_otp_code(
                "Verifica email",
                "Clicca su https://example.com/verify/482910 oppure www.bank.it/otp/123456",
                "Mail"
            ),
            None
        );
        assert_eq!(
            extract_otp_code(
                "Confirm email",
                "Account user482910@example.com needs confirmation.",
                "Mail"
            ),
            None
        );
    }

    #[test]
    fn rejects_regular_chat_messages_without_otp_keywords() {
        assert_eq!(
            extract_otp_code(
                "Marco",
                "Ci vediamo alle 18, il civico è 482910 e il tavolo 123-456.",
                "WhatsApp"
            ),
            None
        );
        assert_eq!(
            extract_otp_code(
                "Hotpot Dinner",
                "Reservation for 6 at 482910 Main St.",
                "Messages"
            ),
            None
        );
    }

    #[test]
    fn handles_unicode_title_and_body_without_panicking() {
        assert_eq!(
            extract_otp_code(
                "İSTANBUL BANK — Verifica",
                "Il tuo codice monouso è 519283 🚀",
                "SMS"
            ),
            Some("519283".to_owned())
        );
        assert_eq!(
            extract_otp_code(
                "Auth",
                "Login code: 482910 - 5 min validity",
                "SMS"
            ),
            Some("482910".to_owned())
        );
    }
}
