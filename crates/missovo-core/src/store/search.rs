//! Turns what the user typed into an FTS5 query and message filters.

/// What a message has to satisfy. `None` or false means no condition.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Search {
    /// Always a valid FTS5 expression.
    pub fts: Option<String>,
    pub attachment: bool,
    pub unread: Option<bool>,
    pub starred: bool,
    /// Local calendar days, YYYY-MM-DD.
    pub before: Option<String>,
    pub after: Option<String>,
    /// Text was typed that holds nothing to search for, such as "!?".
    pub nothing: bool,
}

struct Token {
    operator: Option<String>,
    value: String,
    /// The value was closed with a quote, so the user is done typing it.
    quoted: bool,
}

pub(super) fn parse(input: &str) -> Search {
    let mut search = Search::default();
    let mut terms = Vec::new();
    let tokens = tokenize(input);
    let last = tokens.len().saturating_sub(1);
    for (i, token) in tokens.iter().enumerate() {
        let value = token.value.as_str();
        let mut text = value.to_owned();
        let mut column = "";
        let mut prefix = i == last && !token.quoted;
        if let Some(operator) = &token.operator {
            let date = is_date(value).then(|| value.to_owned());
            match (operator.as_str(), value.to_lowercase().as_str()) {
                // Still being typed.
                ("from" | "to" | "subject" | "has" | "is" | "before" | "after", "") => continue,
                ("from", _) => (column, prefix) = ("sender : ", !token.quoted),
                ("to", _) => (column, prefix) = ("recipients : ", !token.quoted),
                ("subject", _) => column = "subject : ",
                ("has", "attachment" | "attachments") => {
                    search.attachment = true;
                    continue;
                }
                ("is", "unread") => {
                    search.unread = Some(true);
                    continue;
                }
                ("is", "read") => {
                    search.unread = Some(false);
                    continue;
                }
                ("is", "starred") => {
                    search.starred = true;
                    continue;
                }
                ("before", _) if date.is_some() => {
                    search.before = search.before.into_iter().chain(date).min();
                    continue;
                }
                ("after", _) if date.is_some() => {
                    search.after = search.after.into_iter().chain(date).max();
                    continue;
                }
                // Not one of ours, e.g. "re:invoice" or "10:30".
                _ => text = format!("{operator} {value}"),
            }
        }
        // A phrase without a letter or digit has no tokens and matches nothing.
        if text.chars().any(char::is_alphanumeric) {
            terms.push(format!(
                "{column}\"{text}\"{}",
                if prefix { " *" } else { "" }
            ));
        } else {
            search.nothing = true;
        }
    }
    if !terms.is_empty() {
        search.fts = Some(terms.join(" AND "));
        search.nothing = false;
    }
    search
}

/// Splits at white space, except inside double quotes. Quotes and control
/// characters never reach a value, so it is safe inside an FTS5 string.
fn tokenize(input: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut chars = input
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .peekable();
    loop {
        while chars.next_if(|c| c.is_whitespace()).is_some() {}
        if chars.peek().is_none() {
            return tokens;
        }
        let mut token = Token {
            operator: None,
            value: String::new(),
            quoted: false,
        };
        while let Some(c) = chars.next_if(|c| !c.is_whitespace()) {
            match c {
                '"' => {
                    token
                        .value
                        .extend(std::iter::from_fn(|| chars.next_if(|c| *c != '"')));
                    token.quoted = chars.next().is_some();
                }
                ':' if token.operator.is_none() && !token.quoted && !token.value.is_empty() => {
                    token.operator = Some(std::mem::take(&mut token.value).to_lowercase());
                }
                c => {
                    token.value.push(c);
                    token.quoted = false;
                }
            }
        }
        tokens.push(token);
    }
}

fn is_date(text: &str) -> bool {
    let bytes = text.as_bytes();
    let number = |range: std::ops::Range<usize>| {
        text.get(range)
            .and_then(|t| t.parse::<u32>().ok())
            .unwrap_or(0)
    };
    bytes.len() == 10
        && bytes.iter().enumerate().all(|(i, b)| {
            if i == 4 || i == 7 {
                *b == b'-'
            } else {
                b.is_ascii_digit()
            }
        })
        && (1..=12).contains(&number(5..7))
        && (1..=31).contains(&number(8..10))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fts(input: &str) -> String {
        parse(input).fts.unwrap_or_default()
    }

    #[test]
    fn words_and_operators() {
        assert_eq!(fts("hello wor"), "\"hello\" AND \"wor\" *");
        assert_eq!(
            fts("from:Ann report"),
            "sender : \"Ann\" * AND \"report\" *"
        );
        assert_eq!(
            fts("SUBJECT:\"big plan\" x"),
            "subject : \"big plan\" AND \"x\" *"
        );
        assert_eq!(fts("\"exact words\""), "\"exact words\"");
        assert_eq!(fts("re:invoice"), "\"re invoice\" *");
        assert_eq!(fts("\"never closed"), "\"never closed\" *");
    }

    #[test]
    fn filters() {
        let search =
            parse("has:attachment is:unread is:starred before:2024-02-01 after:2023-01-01");
        let expected = Search {
            attachment: true,
            unread: Some(true),
            starred: true,
            before: Some("2024-02-01".into()),
            after: Some("2023-01-01".into()),
            ..Search::default()
        };
        assert_eq!(search, expected);
        assert_eq!(parse("from: is:"), Search::default());
        assert_eq!(parse("   "), Search::default());
    }

    #[test]
    fn invalid_dates_are_text() {
        assert!(parse("before:2024-13-01").before.is_none());
        assert!(parse("before:20240101").before.is_none());
        assert!(parse("before:é024-01-0").fts.is_some());
    }

    #[test]
    fn punctuation_alone_finds_nothing() {
        assert!(parse("!?").nothing);
        assert!(!parse("!? word").nothing);
    }
}
