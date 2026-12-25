//! The wordlists that come with fuzztally, so a first scan needs no download: `-w @leaks`.
//! They are short and written for this program, not copied from another collection. For a
//! long scan, SecLists and the like are the better choice. Names that do something when
//! they are asked for (`logout`, `cron`, `actuator/heapdump`) are left out.

pub struct BuiltIn {
    /// As given to `-w`, with the `@`.
    pub name: &'static str,
    pub about: &'static str,
    text: &'static str,
}

pub const LISTS: &[BuiltIn] = &[
    BuiltIn { name: "@common", about: "pages and folders most sites have", text: include_str!("lists/common.txt") },
    BuiltIn { name: "@api", about: "where APIs live and describe themselves", text: include_str!("lists/api.txt") },
    BuiltIn { name: "@modern", about: "frameworks, cloud tools, .well-known, files of AI agents", text: include_str!("lists/modern.txt") },
    BuiltIn {
        name: "@legacy",
        about: "old code: ASP, CGI, FrontPage, ColdFusion, Java servers, early PHP",
        text: include_str!("lists/legacy.txt"),
    },
    BuiltIn { name: "@leaks", about: "settings, keys, dumps, logs, version control", text: include_str!("lists/leaks.txt") },
];

/// Every list, each word once.
pub const ALL: &str = "@all";

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with("# "))
}

/// The words of the lists in `names`, like `@leaks` or `@leaks,@legacy`, each once, or why
/// there are none. `None` when `names` is a file, not `@...`.
pub fn get(names: &str) -> Option<Result<Vec<String>, String>> {
    if !names.starts_with('@') {
        return None;
    }
    let mut out = Vec::new();
    for name in names.split(',').map(str::trim) {
        let before = out.len();
        out.extend(LISTS.iter().filter(|l| name == ALL || l.name == name).flat_map(|l| words(l.text)));
        if out.len() == before {
            let known: Vec<&str> = LISTS.iter().map(|l| l.name).collect();
            return Some(Err(format!(
                "there is no built-in list '{name}'; there are {} and {ALL} (a file of that name is ./{name})",
                known.join(", ")
            )));
        }
    }
    let mut seen = std::collections::HashSet::new();
    Some(Ok(out.into_iter().filter(|w| seen.insert(*w)).map(str::to_string).collect()))
}

/// `fuzztally lists [NAME]`: what there is, or the words of one list, to look at or to
/// save and change.
pub fn command(name: Option<&str>) -> Result<String, String> {
    let Some(name) = name.filter(|n| !matches!(*n, "-h" | "--help")) else {
        let mut out = String::new();
        for l in LISTS {
            out.push_str(&format!("{:<9} {:>4} words  {}\n", l.name, get(l.name).unwrap()?.len(), l.about));
        }
        out.push_str(&format!("{ALL:<9} {:>4} words  every list, each word once\n", get(ALL).unwrap()?.len()));
        out.push_str("\nUse one with -w @leaks, or several with -w @leaks,@legacy. Print one with: fuzztally lists @leaks\n");
        return Ok(out);
    };
    let name = if name.starts_with('@') { name.to_string() } else { format!("@{name}") };
    Ok(get(&name).unwrap()?.join("\n") + "\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_are_clean() {
        for l in LISTS {
            let w: Vec<&str> = words(l.text).collect();
            let unique: std::collections::HashSet<&&str> = w.iter().collect();
            assert_eq!(unique.len(), w.len(), "{} has a word twice", l.name);
            for x in w {
                assert!(!x.starts_with('/') && !x.contains([' ', '#', '\\']) && x.is_ascii(), "{}: {x}", l.name);
                // a scan that only reads must not ask for names that do something
                assert!(
                    !["logout", "signout", "delete", "shutdown", "reboot", "heapdump", "cron", "migrate", "reset"]
                        .iter()
                        .any(|d| x.to_lowercase().contains(d)),
                    "{x}"
                );
            }
        }
    }

    #[test]
    fn names() {
        assert!(get("words.txt").is_none());
        assert!(get("@nope").unwrap().unwrap_err().contains("@common"));
        let all = get(ALL).unwrap().unwrap();
        assert!(all.iter().filter(|w| *w == ".env").count() == 1);
        assert!(all.len() > get("@leaks").unwrap().unwrap().len());
        assert!(get("@leaks,@nope").unwrap().is_err());
        let two = get("@leaks,@legacy").unwrap().unwrap();
        assert!(two.contains(&"trace.axd".to_string()) && two.contains(&".htpasswd".to_string()));
        assert!(command(None).unwrap().contains("@legacy"));
        assert_eq!(command(Some("--help")), command(None));
        assert_eq!(command(Some("leaks")), command(Some("@leaks")));
    }
}
