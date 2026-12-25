//! Making sense of a LIST reply: names, roles and which mailboxes to skip.

use base64::Engine as _;
use base64::alphabet::Alphabet;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use opentelex_core::models::FolderRole;

const MAX_FOLDERS: usize = 5000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    /// Exactly as the server wrote it, for use in commands.
    pub path: String,
    /// For people.
    pub name: String,
    pub role: FolderRole,
    /// Gmail's All Mail, which also holds what is in the inbox and in Sent.
    pub all_mail: bool,
}

/// Lower case, without the namespace prefix. A name listed first wins when a
/// mailbox has several candidates.
const NAMES: &[(FolderRole, &[&str])] = &[
    (
        FolderRole::Sent,
        &[
            "sent",
            "sent items",
            "sent messages",
            "sent mail",
            "sent-mail",
            "gesendet",
            "gesendete elemente",
            "gesendete objekte",
            "gesendete nachrichten",
            "envoyés",
            "messages envoyés",
            "éléments envoyés",
            "courrier envoyé",
            "enviados",
            "elementos enviados",
            "mensajes enviados",
            "correo enviado",
            "itens enviados",
            "mensagens enviadas",
            "enviadas",
            "posta inviata",
            "inviati",
            "inviata",
            "messaggi inviati",
            "verzonden",
            "verzonden items",
            "verzonden berichten",
            "skickat",
            "skickade",
            "sendt",
            "sendte elementer",
            "sendt post",
            "lähetetyt",
            "wysłane",
            "elementy wysłane",
            "odeslané",
            "odeslaná pošta",
            "elküldött",
            "trimise",
            "gönderilmiş öğeler",
            "gönderilenler",
            "отправленные",
            "надіслані",
            "已发送",
            "已发送邮件",
            "寄件備份",
            "送信済み",
            "送信済みアイテム",
            "보낸 편지함",
            "보낸편지함",
        ],
    ),
    (
        FolderRole::Drafts,
        &[
            "drafts",
            "draft",
            "entwürfe",
            "entwurf",
            "brouillons",
            "brouillon",
            "borradores",
            "borrador",
            "rascunhos",
            "rascunho",
            "bozze",
            "bozza",
            "concepten",
            "utkast",
            "kladder",
            "kladde",
            "luonnokset",
            "szkice",
            "wersje robocze",
            "koncepty",
            "rozepsané",
            "piszkozatok",
            "ciorne",
            "taslaklar",
            "черновики",
            "чернетки",
            "草稿",
            "草稿箱",
            "草稿匣",
            "下書き",
            "임시보관함",
            "임시 보관함",
        ],
    ),
    (
        FolderRole::Trash,
        &[
            "trash",
            "deleted items",
            "deleted messages",
            "deleted",
            "bin",
            "papierkorb",
            "gelöschte elemente",
            "gelöschte objekte",
            "corbeille",
            "éléments supprimés",
            "messages supprimés",
            "papelera",
            "elementos eliminados",
            "eliminados",
            "lixeira",
            "lixo",
            "itens excluídos",
            "itens eliminados",
            "cestino",
            "posta eliminata",
            "eliminata",
            "prullenbak",
            "verwijderde items",
            "papperskorgen",
            "borttagna objekt",
            "papirkurv",
            "slettet post",
            "slettede elementer",
            "roskakori",
            "poistetut",
            "kosz",
            "elementy usunięte",
            "koš",
            "odstraněná pošta",
            "törölt elemek",
            "kuka",
            "coș de gunoi",
            "çöp kutusu",
            "silinmiş öğeler",
            "корзина",
            "удаленные",
            "удалённые",
            "кошик",
            "已删除",
            "已删除邮件",
            "垃圾桶",
            "ゴミ箱",
            "削除済みアイテム",
            "휴지통",
            "지운 편지함",
        ],
    ),
    (
        FolderRole::Spam,
        &[
            "junk",
            "spam",
            "junk e-mail",
            "junk email",
            "junk mail",
            "bulk mail",
            "bulk",
            "spamverdacht",
            "junk-e-mail",
            "unerwünscht",
            "indésirables",
            "courrier indésirable",
            "pourriel",
            "correo no deseado",
            "no deseado",
            "correo basura",
            "lixo eletrônico",
            "lixo eletrónico",
            "posta indesiderata",
            "indesiderata",
            "ongewenste e-mail",
            "ongewenst",
            "skräppost",
            "søppelpost",
            "uønsket e-post",
            "uønsket mail",
            "roskaposti",
            "wiadomości-śmieci",
            "nevyžádaná pošta",
            "levélszemét",
            "gereksiz",
            "gereksiz e-posta",
            "спам",
            "нежелательная почта",
            "垃圾邮件",
            "垃圾郵件",
            "迷惑メール",
            "스팸메일함",
            "스팸함",
            "정크 메일",
        ],
    ),
    (
        FolderRole::Archive,
        &[
            "archive",
            "archives",
            "archived",
            "all mail",
            "archiv",
            "archivo",
            "archivados",
            "arquivo",
            "arquivados",
            "archivio",
            "archief",
            "arkiv",
            "arkisto",
            "archiwum",
            "archív",
            "archívum",
            "arhivă",
            "arşiv",
            "архив",
            "архів",
            "归档",
            "存档",
            "封存",
            "アーカイブ",
            "보관",
            "보관함",
        ],
    ),
];

fn special_use(attr: &str) -> Option<FolderRole> {
    Some(match attr.to_ascii_lowercase().as_str() {
        "\\sent" => FolderRole::Sent,
        "\\drafts" => FolderRole::Drafts,
        "\\archive" => FolderRole::Archive,
        "\\junk" | "\\spam" => FolderRole::Spam,
        "\\trash" => FolderRole::Trash,
        _ => return None,
    })
}

/// Inbox first, then the folders people look at, bulk last. Every role except
/// `Other` is given to one folder at most.
pub fn sort_out(list: Vec<(Vec<String>, Option<char>, Vec<u8>)>, gmail: bool) -> Vec<Listed> {
    struct Candidate {
        listed: Listed,
        /// Lower-case name without the prefix, for guessing.
        plain: String,
        marked: bool,
    }
    let mut found: Vec<Candidate> = Vec::new();
    for (attrs, delimiter, raw) in list {
        let has = |name: &str| attrs.iter().any(|a| a.eq_ignore_ascii_case(name));
        // The last two are views on mail that lives in other folders.
        if ["\\Noselect", "\\NonExistent", "\\Flagged", "\\Important"]
            .iter()
            .any(|a| has(a))
        {
            continue;
        }
        let all = has("\\All") || has("\\AllMail");
        if all && !gmail {
            continue;
        }
        let Ok(mut path) = String::from_utf8(raw) else {
            continue;
        };
        if path.is_empty() || path.chars().any(char::is_control) {
            continue;
        }
        let inbox = path.eq_ignore_ascii_case("INBOX");
        if inbox {
            path = "INBOX".into();
        }
        if found.iter().any(|c| c.listed.path == path) || found.len() >= MAX_FOLDERS {
            continue;
        }
        let mut name = decode_utf7(&path);
        if let Some(delimiter) = delimiter {
            for prefix in ["INBOX", "[Gmail]", "[Google Mail]"] {
                let rest = name
                    .get(..prefix.len())
                    .filter(|p| p.eq_ignore_ascii_case(prefix));
                let rest = rest.and_then(|_| name[prefix.len()..].strip_prefix(delimiter));
                if let Some(rest) = rest.filter(|r| !r.is_empty()) {
                    name = rest.to_owned();
                    break;
                }
            }
            name = name.replace(delimiter, "/");
        }
        let marked = attrs.iter().find_map(|a| special_use(a));
        let role = if inbox {
            FolderRole::Inbox
        } else if all {
            FolderRole::Archive
        } else {
            marked.unwrap_or(FolderRole::Other)
        };
        let plain = name.to_lowercase();
        if inbox {
            name = "Inbox".into();
        }
        let marked = role != FolderRole::Other;
        found.push(Candidate {
            listed: Listed {
                path,
                name,
                role,
                all_mail: all,
            },
            plain,
            marked,
        });
    }
    for (role, names) in NAMES {
        let mut marked = found.iter_mut().filter(|c| c.listed.role == *role);
        if marked.next().is_some() {
            marked.for_each(|c| c.listed.role = FolderRole::Other);
            continue;
        }
        let guess = names
            .iter()
            .find_map(|n| found.iter().position(|c| !c.marked && c.plain == *n));
        if let Some(i) = guess {
            found[i].listed.role = *role;
            found[i].marked = true;
        }
    }
    let mut out: Vec<Listed> = found.into_iter().map(|c| c.listed).collect();
    out.sort_by_key(|f| match f.role {
        FolderRole::Inbox => 0,
        FolderRole::Sent => 1,
        FolderRole::Drafts => 2,
        FolderRole::Archive => 3,
        FolderRole::Other => 4,
        FolderRole::Trash => 5,
        FolderRole::Spam => 6,
    });
    out
}

/// Where a missing folder for this role would go, the best guess first. Some
/// servers keep every folder below INBOX.
pub fn new_paths(listed: &[Listed], delimiter: Option<char>, role: FolderRole) -> Vec<String> {
    let name = match role {
        FolderRole::Sent => "Sent",
        FolderRole::Drafts => "Drafts",
        FolderRole::Archive => "Archive",
        FolderRole::Trash => "Trash",
        FolderRole::Spam => "Junk",
        FolderRole::Inbox | FolderRole::Other => return Vec::new(),
    };
    let Some(delimiter) = delimiter else {
        return vec![name.into()];
    };
    let below = |path: &str| {
        path.get(..5)
            .is_some_and(|p| p.eq_ignore_ascii_case("INBOX"))
            && path[5..].starts_with(delimiter)
    };
    let mut others = listed
        .iter()
        .filter(|f| f.role != FolderRole::Inbox)
        .peekable();
    let nested = others.peek().is_some() && others.all(|f| below(&f.path));
    let mut paths = vec![name.to_owned(), format!("INBOX{delimiter}{name}")];
    if nested {
        paths.reverse();
    }
    // What has that name is there for something else.
    paths.retain(|p| !listed.iter().any(|f| f.path.eq_ignore_ascii_case(p)));
    paths
}

/// Modified UTF-7 (RFC 3501, 5.1.3). Text that is not valid comes back as it was.
fn decode_utf7(text: &str) -> String {
    try_decode_utf7(text).unwrap_or_else(|| text.to_owned())
}

fn try_decode_utf7(text: &str) -> Option<String> {
    let alphabet =
        Alphabet::new("ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+,").ok()?;
    let config = GeneralPurposeConfig::new()
        .with_decode_padding_mode(DecodePaddingMode::Indifferent)
        .with_decode_allow_trailing_bits(true);
    let engine = GeneralPurpose::new(&alphabet, config);
    let mut out = String::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('&') {
        out.push_str(before);
        let (code, after) = after.split_once('-')?;
        if code.is_empty() {
            out.push('&');
        } else {
            let bytes = engine.decode(code).ok()?;
            if bytes.len() % 2 != 0 {
                return None;
            }
            let units: Vec<u16> = bytes
                .chunks_exact(2)
                .map(|p| u16::from_be_bytes([p[0], p[1]]))
                .collect();
            let decoded = String::from_utf16(&units).ok()?;
            if decoded.chars().any(char::is_control) {
                return None;
            }
            out.push_str(&decoded);
        }
        rest = after;
    }
    out.push_str(rest);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(attrs: &str, name: &str) -> (Vec<String>, Option<char>, Vec<u8>) {
        (
            attrs.split_whitespace().map(str::to_owned).collect(),
            Some('/'),
            name.as_bytes().to_vec(),
        )
    }

    fn role(list: &[Listed], path: &str) -> FolderRole {
        list.iter().find(|f| f.path == path).unwrap().role
    }

    #[test]
    fn utf7() {
        assert_eq!(decode_utf7("Entw&APw-rfe"), "Entwürfe");
        assert_eq!(decode_utf7("&U,BTFw-/a&-b"), "台北/a&b");
        assert_eq!(decode_utf7("&2D3eAA-"), "😀");
        for odd in ["a&b", "&!-", "&2D0-", "&AA-", "&AAo-"] {
            assert_eq!(decode_utf7(odd), odd);
        }
    }

    #[test]
    fn gmail() {
        let list = sort_out(
            vec![
                item("\\HasNoChildren", "INBOX"),
                item("\\HasChildren \\Noselect", "[Gmail]"),
                item("\\All", "[Gmail]/All Mail"),
                item("\\Drafts", "[Gmail]/Drafts"),
                item("\\Important", "[Gmail]/Important"),
                item("\\Sent", "[Gmail]/Sent Mail"),
                item("\\Junk", "[Gmail]/Spam"),
                item("\\Flagged", "[Gmail]/Starred"),
                item("\\Trash", "[Gmail]/Papierkorb"),
                item("", "Archive"),
            ],
            true,
        );
        assert_eq!(list.len(), 7);
        assert_eq!(list[0].role, FolderRole::Inbox);
        let all = list.iter().find(|f| f.all_mail).unwrap();
        assert_eq!(
            (all.name.as_str(), all.role),
            ("All Mail", FolderRole::Archive)
        );
        assert_eq!(role(&list, "Archive"), FolderRole::Other);
        assert_eq!(role(&list, "[Gmail]/Papierkorb"), FolderRole::Trash);
    }

    #[test]
    fn names_when_nothing_is_marked() {
        let list = sort_out(
            vec![
                item("", "inbox"),
                item("", "INBOX/Entw&APw-rfe"),
                item("", "Gesendete Elemente"),
                item("", "Sent"),
                item("", "Work/Trash"),
                item("", "&BBoEPgRABDcEOAQ9BDA-"),
                item("\\All", "All"),
            ],
            false,
        );
        assert_eq!(list[0].path, "INBOX");
        assert_eq!(role(&list, "INBOX/Entw&APw-rfe"), FolderRole::Drafts);
        assert_eq!(role(&list, "Sent"), FolderRole::Sent);
        assert_eq!(role(&list, "Gesendete Elemente"), FolderRole::Other);
        assert_eq!(role(&list, "Work/Trash"), FolderRole::Other);
        assert_eq!(role(&list, "&BBoEPgRABDcEOAQ9BDA-"), FolderRole::Trash);
        assert!(list.iter().all(|f| f.path != "All"));
    }

    #[test]
    fn missing_folders_go_where_the_others_are() {
        let paths = |names: &[&str], delimiter| {
            let list = names
                .iter()
                .map(|n| (vec![], delimiter, n.as_bytes().to_vec()));
            new_paths(
                &sort_out(list.collect(), false),
                delimiter,
                FolderRole::Drafts,
            )
        };
        assert_eq!(
            paths(&["INBOX", "Sent"], Some('/')),
            ["Drafts", "INBOX/Drafts"]
        );
        assert_eq!(
            paths(&["INBOX", "INBOX.Sent", "INBOX.Work"], Some('.')),
            ["INBOX.Drafts", "Drafts"]
        );
        assert_eq!(paths(&["INBOX", "INBOX.a", "b"], Some('.'))[0], "Drafts");
        assert_eq!(paths(&["INBOX"], None), ["Drafts"]);
    }

    #[test]
    fn marks_beat_names_and_hostile_names_are_dropped() {
        let list = sort_out(
            vec![
                item("\\Trash", "Sent"),
                item("\\Sent", "Out"),
                item("\\Sent", "Out2"),
                item("", "x\r\nA1 LOGOUT"),
            ],
            false,
        );
        assert_eq!(list.len(), 3);
        assert_eq!(role(&list, "Sent"), FolderRole::Trash);
        assert_eq!(role(&list, "Out"), FolderRole::Sent);
        assert_eq!(role(&list, "Out2"), FolderRole::Other);
    }
}
