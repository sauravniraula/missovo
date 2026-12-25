//! Turns what the user typed into an FTS5 query and message filters.

use crate::{Error, Result};

/// What a conversation has to satisfy. `None` or false means no condition.
///
/// `fts`, `attachment`, `before` and `after` have to be met by one message, all
/// together. Everything else is about the conversation as a whole.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Search {
    /// Always a valid FTS5 expression.
    pub fts: Option<String>,
    /// The same for what no message of the conversation may match.
    pub excluded: Option<String>,
    pub attachment: Option<bool>,
    pub unread: Option<bool>,
    pub starred: Option<bool>,
    pub bulk: Option<bool>,
    /// Local calendar days, YYYY-MM-DD.
    pub before: Option<String>,
    pub after: Option<String>,
    /// The same for the latest message.
    pub latest_before: Option<String>,
    pub latest_after: Option<String>,
    /// No message may be older than this.
    pub oldest_after: Option<String>,
    /// Text was typed that holds nothing to search for, such as "!?".
    pub nothing: bool,
}

struct Token {
    /// It started with a minus.
    excluded: bool,
    operator: Option<String>,
    value: String,
    /// The value was closed with a quote, so the user is done typing it.
    quoted: bool,
    /// Some of it was in quotes, so commas are part of the text.
    literal: bool,
    /// Further values, any of which will do: `from:a OR from:b`.
    or: Vec<Token>,
}

impl Token {
    fn is_people(&self) -> bool {
        matches!(self.operator.as_deref(), Some("from" | "to"))
    }

    fn is_or(&self) -> bool {
        self.operator.is_none() && !self.excluded && !self.literal && self.value == "OR"
    }

    /// Every value that will do, with whether it is complete.
    fn values(&self) -> Vec<(&str, bool)> {
        let own: Vec<(&str, bool)> = if self.is_people() && !self.literal {
            self.value.split(',').map(|v| (v, false)).collect()
        } else {
            vec![(self.value.as_str(), self.quoted)]
        };
        let more = self.or.iter().flat_map(Token::values);
        own.into_iter().chain(more).collect()
    }
}

/// The later of two days.
fn latest(a: Option<String>, b: Option<String>) -> Option<String> {
    a.into_iter().chain(b).max()
}

fn earliest(a: Option<String>, b: Option<String>) -> Option<String> {
    a.into_iter().chain(b).min()
}

pub(super) fn parse(input: &str) -> Search {
    let mut search = Search::default();
    let mut terms = Vec::new();
    let mut excluded = Vec::new();
    let tokens = join_alternatives(tokenize(input));
    let last = tokens.len().saturating_sub(1);
    for (i, token) in tokens.iter().enumerate() {
        let value = token.value.as_str();
        let wanted = !token.excluded;
        let mut column = "";
        // Leaving out too much is safer than too little, so what is excluded
        // covers longer words wherever it stands.
        let mut prefix = i == last || token.excluded;
        let mut text = None;
        if let Some(operator) = &token.operator {
            let date = is_date(value).then(|| value.to_owned());
            match (operator.as_str(), value.to_lowercase().as_str()) {
                // Still being typed.
                (
                    "from" | "to" | "subject" | "has" | "is" | "before" | "after" | "latest_before"
                    | "latest_after",
                    "",
                ) if token.or.is_empty() => continue,
                ("from", _) => (column, prefix) = ("sender : ", true),
                ("to", _) => (column, prefix) = ("recipients : ", true),
                ("subject", _) => column = "subject : ",
                ("has", "attachment" | "attachments") => {
                    search.attachment = Some(wanted);
                    continue;
                }
                ("is", "unread") => {
                    search.unread = Some(wanted);
                    continue;
                }
                ("is", "read") => {
                    search.unread = Some(!wanted);
                    continue;
                }
                ("is", "starred") => {
                    search.starred = Some(wanted);
                    continue;
                }
                ("is", "bulk") => {
                    search.bulk = Some(wanted);
                    continue;
                }
                ("before", _) if date.is_some() => {
                    if wanted {
                        search.before = earliest(search.before, date);
                    } else {
                        search.oldest_after = latest(search.oldest_after, date);
                    }
                    continue;
                }
                ("after", _) if date.is_some() => {
                    if wanted {
                        search.after = latest(search.after, date);
                    } else {
                        // No message from then on: the latest one is older.
                        search.latest_before = earliest(search.latest_before, date);
                    }
                    continue;
                }
                ("latest_before" | "latest_after", _) if date.is_some() => {
                    if (operator == "latest_before") == wanted {
                        search.latest_before = earliest(search.latest_before, date);
                    } else {
                        search.latest_after = latest(search.latest_after, date);
                    }
                    continue;
                }
                // Not one of ours, e.g. "re:invoice" or "10:30".
                _ => text = Some(format!("{operator} {value}")),
            }
        }
        let values = match &text {
            Some(text) => vec![(text.as_str(), token.quoted)],
            None => token.values(),
        };
        let phrases: Vec<String> = values
            .into_iter()
            // A phrase without a letter or digit has no tokens and matches nothing.
            .filter(|(text, _)| text.chars().any(char::is_alphanumeric))
            .map(|(text, quoted)| {
                let more = if prefix && !quoted { " *" } else { "" };
                format!("{column}\"{text}\"{more}")
            })
            .collect();
        if token.excluded {
            excluded.extend(phrases);
        } else if phrases.is_empty() {
            search.nothing = true;
        } else if phrases.len() == 1 {
            terms.extend(phrases);
        } else {
            terms.push(format!("({})", phrases.join(" OR ")));
        }
    }
    if !terms.is_empty() {
        search.fts = Some(terms.join(" AND "));
        search.nothing = false;
    }
    if !excluded.is_empty() {
        search.excluded = Some(excluded.join(" OR "));
    }
    search
}

/// Refuses what [`parse`] would take for plain text or leave out although it
/// was probably meant as a filter. A search box has to accept anything, but a
/// change to thousands of conversations must not rest on a typing error.
pub fn check_search(input: &str) -> Result<()> {
    let problem = join_alternatives(tokenize(input)).iter().find_map(problem);
    problem.map_or(Ok(()), |p| Err(Error::Invalid(p)))
}

fn problem(token: &Token) -> Option<String> {
    let value = token.value.as_str();
    let start = token.operator.as_deref().unwrap_or(value);
    if start.starts_with(['(', '{']) && !token.literal {
        return Some(BRACKETS.into());
    }
    let Some(operator) = token.operator.as_deref() else {
        return match value {
            _ if token.literal => None,
            "OR" => Some("OR only works between two from: or two to: filters".into()),
            "AND" => Some("Leave out AND: all filters have to match anyway".into()),
            "NOT" => Some("Put a minus in front of a filter to exclude it, not NOT".into()),
            _ if !value.chars().any(char::is_alphanumeric) => {
                Some(format!("{value:?} is nothing to search for"))
            }
            _ => None,
        };
    };
    let known = match operator {
        "from" | "to" | "subject" => {
            if value.starts_with(['(', '{']) && !token.literal {
                return Some(BRACKETS.into());
            }
            let values = token.values();
            let empty = |(v, _): &(&str, bool)| !v.chars().any(char::is_alphanumeric);
            if values.iter().any(empty) {
                return Some(format!(
                    "{operator}: needs a value right after the colon, without a space"
                ));
            }
            return None;
        }
        "has" => matches!(value.to_lowercase().as_str(), "attachment" | "attachments"),
        "is" => matches!(
            value.to_lowercase().as_str(),
            "unread" | "read" | "starred" | "bulk"
        ),
        "before" | "after" | "latest_before" | "latest_after" => {
            if !is_date(value) {
                return Some(format!("{operator}: needs a date such as 2026-01-31"));
            }
            true
        }
        _ => false,
    };
    (!known).then(|| {
        format!("There is no filter {operator}:{value}. To look for that text, put it in quotes")
    })
}

const BRACKETS: &str =
    "Brackets are not understood. For several senders write from:a.example,b.example";

/// Turns `from:a OR from:b` into one token. Any other OR is a word.
fn join_alternatives(tokens: Vec<Token>) -> Vec<Token> {
    let mut out: Vec<Token> = Vec::new();
    let mut tokens = tokens.into_iter().peekable();
    while let Some(token) = tokens.next() {
        if token.is_or()
            && let Some(before) = out.last_mut().filter(|t| t.is_people() && !t.excluded)
            && let Some(after) = tokens.next_if(|t| !t.excluded && t.operator == before.operator)
        {
            before.or.push(after);
        } else {
            out.push(token);
        }
    }
    out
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
            excluded: false,
            operator: None,
            value: String::new(),
            quoted: false,
            literal: false,
            or: Vec::new(),
        };
        if chars.next_if_eq(&'-').is_some() {
            token.excluded = chars
                .peek()
                .is_some_and(|c| c.is_alphanumeric() || *c == '"');
            if !token.excluded {
                token.value.push('-');
            }
        }
        while let Some(c) = chars.next_if(|c| !c.is_whitespace()) {
            match c {
                '"' => {
                    token
                        .value
                        .extend(std::iter::from_fn(|| chars.next_if(|c| *c != '"')));
                    token.quoted = chars.next().is_some();
                    token.literal = true;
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
            attachment: Some(true),
            unread: Some(true),
            starred: Some(true),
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

    #[test]
    fn exclusions() {
        let search = parse("report -from:github.com -subject:invoice -\"last call\" -is:starred");
        assert_eq!(search.fts.as_deref(), Some("\"report\""));
        assert_eq!(
            search.excluded.as_deref(),
            Some("sender : \"github.com\" * OR subject : \"invoice\" * OR \"last call\"")
        );
        assert_eq!(search.starred, Some(false));
        let only = parse("-news");
        assert_eq!((only.fts, only.nothing), (None, false));
        assert_eq!(parse("-has:attachment").attachment, Some(false));
        assert_eq!(parse("-is:read").unread, Some(true));
        // A dash that is not in front of a word is punctuation, as before.
        assert_eq!(fts("a - b"), "\"a\" AND \"b\" *");
        assert_eq!(fts("well-known"), "\"well-known\" *");
    }

    #[test]
    fn several_people() {
        let either = "(sender : \"a.test\" * OR sender : \"b.test\" *)";
        assert_eq!(fts("from:a.test,b.test"), either);
        assert_eq!(fts("from:a.test OR from:b.test"), either);
        assert_eq!(
            fts("from:a,b OR from:\"c\" x"),
            "(sender : \"a\" * OR sender : \"b\" * OR sender : \"c\") AND \"x\" *"
        );
        assert_eq!(fts("from:\"Smith, Jo\""), "sender : \"Smith, Jo\"");
        assert_eq!(
            parse("-from:a,b").excluded.as_deref(),
            Some("sender : \"a\" * OR sender : \"b\" *")
        );
        // Anywhere else it is a word.
        assert_eq!(fts("this OR that"), "\"this\" AND \"OR\" AND \"that\" *");
    }

    #[test]
    fn latest_message() {
        let search = parse("latest_before:2026-07-01 latest_after:2026-01-01");
        assert_eq!(search.latest_before.as_deref(), Some("2026-07-01"));
        assert_eq!(search.latest_after.as_deref(), Some("2026-01-01"));
        assert_eq!((search.before, search.after), (None, None));
        assert_eq!(
            parse("-after:2026-07-01").latest_before.as_deref(),
            Some("2026-07-01")
        );
        assert_eq!(
            parse("-before:2026-07-01").oldest_after.as_deref(),
            Some("2026-07-01")
        );
    }

    #[test]
    fn doubtful_filters_are_refused() {
        for good in [
            "",
            "lunch -from:github.com,x.test is:bulk -is:starred latest_before:2026-07-01",
            "from:a OR from:b",
            "\"re:invoice\" -\"NOT\" has:attachment",
        ] {
            assert!(check_search(good).is_ok(), "{good}");
        }
        for (bad, why) in [
            ("from: github.com", "right after the colon"),
            ("from:a, b", "right after the colon"),
            ("from:(a OR b)", "Brackets"),
            ("{from:a from:b}", "Brackets"),
            ("form:github.com", "no filter form:"),
            ("is:bulky", "no filter is:bulky"),
            ("latest_before:July", "needs a date"),
            ("-before:2026-13-01", "needs a date"),
            ("a OR b", "OR only works"),
            ("NOT from:a", "minus"),
            ("- from:a", "nothing to search for"),
        ] {
            let e = check_search(bad).unwrap_err().to_string();
            assert!(e.contains(why), "{bad}: {e}");
        }
    }
}
