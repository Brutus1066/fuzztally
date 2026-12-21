//! Match and filter expressions over a found response.
//!
//! ```text
//! status = 200                      status = 200-299 or status = 401
//! size > 1000 and not title ~ "Error"
//! (status = 403 and size = 243)     type = text/html
//! ```
//!
//! Fields: `status`, `size`, `words`, `lines`, `time` (milliseconds) (numbers); `type`, `title`, `redirect`,
//! `body`, `word` (text). `=` and `!=` on numbers also take a range `200-299`.
//! `~` and `!~` match a regular expression (add `(?i)` for any case). `and` binds tighter
//! than `or`; `not` tighter than both.
//!
//! `header.NAME` is a reply header, as in `header.server ~ nginx`. A header that is not
//! there is empty text, so `header.x-frame-options = ""` finds pages without it.

use regex::Regex;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Status,
    Size,
    Words,
    Lines,
    Time,
    Type,
    Title,
    Redirect,
    Body,
    Word,
}

impl Field {
    fn parse(s: &str) -> Option<Field> {
        Some(match s.to_ascii_lowercase().as_str() {
            "status" => Field::Status,
            "size" => Field::Size,
            "words" => Field::Words,
            "lines" => Field::Lines,
            "time" => Field::Time,
            "type" => Field::Type,
            "title" => Field::Title,
            "redirect" => Field::Redirect,
            "body" => Field::Body,
            "word" => Field::Word,
            _ => return None,
        })
    }

    fn numeric(self) -> bool {
        matches!(self, Field::Status | Field::Size | Field::Words | Field::Lines | Field::Time)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Match,
    NoMatch,
}

#[derive(Debug, Clone)]
pub enum Rhs {
    Num(u64),
    Range(u64, u64),
    Text(String),
    Re(Regex),
}

#[derive(Debug, Clone)]
pub enum Expr {
    Or(Box<Expr>, Box<Expr>),
    And(Box<Expr>, Box<Expr>),
    Not(Box<Expr>),
    Cmp(Field, Op, Rhs),
    /// A reply header, by its lower-case name.
    Header(String, Op, Rhs),
}

/// What an expression is checked against.
pub struct View<'a> {
    pub status: u16,
    pub size: usize,
    pub words: usize,
    pub lines: usize,
    /// Milliseconds the reply took.
    pub time_ms: u64,
    pub content_type: &'a str,
    pub title: &'a str,
    pub redirect: &'a str,
    pub body: &'a str,
    pub word: &'a str,
    /// Reply headers, names in lower case.
    pub headers: &'a [(String, String)],
}

impl Expr {
    pub fn eval(&self, v: &View) -> bool {
        match self {
            Expr::Or(a, b) => a.eval(v) || b.eval(v),
            Expr::And(a, b) => a.eval(v) && b.eval(v),
            Expr::Not(a) => !a.eval(v),
            Expr::Cmp(f, op, rhs) => cmp(*f, *op, rhs, v),
            Expr::Header(name, op, rhs) => {
                let values: Vec<&str> = v.headers.iter().filter(|(k, _)| k == name).map(|(_, v)| v.as_str()).collect();
                text_cmp(&values.join(", "), *op, rhs, false)
            }
        }
    }

    /// `body ~ pattern`, for the --fr flag.
    pub fn body_regex(pattern: &str) -> Result<Expr, String> {
        let re = Regex::new(pattern).map_err(|e| format!("bad regular expression '{pattern}': {e}"))?;
        Ok(Expr::Cmp(Field::Body, Op::Match, Rhs::Re(re)))
    }
}

fn cmp(f: Field, op: Op, rhs: &Rhs, v: &View) -> bool {
    if f.numeric() {
        let n = match f {
            Field::Status => v.status as u64,
            Field::Size => v.size as u64,
            Field::Words => v.words as u64,
            Field::Time => v.time_ms,
            _ => v.lines as u64,
        };
        return match (op, rhs) {
            (Op::Eq, Rhs::Num(x)) => n == *x,
            (Op::Ne, Rhs::Num(x)) => n != *x,
            (Op::Eq, Rhs::Range(a, b)) => (*a..=*b).contains(&n),
            (Op::Ne, Rhs::Range(a, b)) => !(*a..=*b).contains(&n),
            (Op::Lt, Rhs::Num(x)) => n < *x,
            (Op::Le, Rhs::Num(x)) => n <= *x,
            (Op::Gt, Rhs::Num(x)) => n > *x,
            (Op::Ge, Rhs::Num(x)) => n >= *x,
            _ => false,
        };
    }
    let text = match f {
        Field::Type => v.content_type,
        Field::Title => v.title,
        Field::Redirect => v.redirect,
        Field::Body => v.body,
        _ => v.word,
    };
    text_cmp(text, op, rhs, f == Field::Type)
}

fn text_cmp(text: &str, op: Op, rhs: &Rhs, any_case: bool) -> bool {
    match (op, rhs) {
        (Op::Eq, Rhs::Text(t)) => {
            if any_case {
                text.eq_ignore_ascii_case(t)
            } else {
                text == t
            }
        }
        (Op::Ne, Rhs::Text(t)) => {
            if any_case {
                !text.eq_ignore_ascii_case(t)
            } else {
                text != t
            }
        }
        (Op::Match, Rhs::Re(re)) => re.is_match(text),
        (Op::NoMatch, Rhs::Re(re)) => !re.is_match(text),
        _ => false,
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    LParen,
    RParen,
    Op(Op),
    /// A bare word: a field, a keyword or an unquoted value.
    Word(String),
    Str(String),
}

fn tokenize(src: &str) -> Result<Vec<(usize, Tok)>, String> {
    let chars: Vec<(usize, char)> = src.char_indices().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let (pos, c) = chars[i];
        let next = chars.get(i + 1).map(|&(_, c)| c);
        match c {
            c if c.is_whitespace() => i += 1,
            '(' => {
                out.push((pos, Tok::LParen));
                i += 1;
            }
            ')' => {
                out.push((pos, Tok::RParen));
                i += 1;
            }
            '=' => {
                out.push((pos, Tok::Op(Op::Eq)));
                i += 1;
            }
            '~' => {
                out.push((pos, Tok::Op(Op::Match)));
                i += 1;
            }
            '!' if next == Some('=') => {
                out.push((pos, Tok::Op(Op::Ne)));
                i += 2;
            }
            '!' if next == Some('~') => {
                out.push((pos, Tok::Op(Op::NoMatch)));
                i += 2;
            }
            '<' | '>' => {
                let (op, step) = match (c, next) {
                    ('<', Some('=')) => (Op::Le, 2),
                    ('>', Some('=')) => (Op::Ge, 2),
                    ('<', _) => (Op::Lt, 1),
                    _ => (Op::Gt, 1),
                };
                out.push((pos, Tok::Op(op)));
                i += step;
            }
            '"' | '\'' => {
                let quote = c;
                let mut s = String::new();
                i += 1;
                loop {
                    match chars.get(i) {
                        None => return Err(format!("the quote opened at position {pos} is never closed")),
                        Some(&(_, '\\')) if matches!(chars.get(i + 1), Some(&(_, q)) if q == quote || q == '\\') => {
                            s.push(chars[i + 1].1);
                            i += 2;
                        }
                        Some(&(_, q)) if q == quote => {
                            i += 1;
                            break;
                        }
                        Some(&(_, ch)) => {
                            s.push(ch);
                            i += 1;
                        }
                    }
                }
                out.push((pos, Tok::Str(s)));
            }
            '!' => return Err(format!("unexpected '!' at position {pos}; use != or !~")),
            _ => {
                let mut s = String::new();
                while let Some(&(_, ch)) = chars.get(i) {
                    if ch.is_whitespace() || "()=~<>!\"'".contains(ch) {
                        break;
                    }
                    s.push(ch);
                    i += 1;
                }
                out.push((pos, Tok::Word(s)));
            }
        }
    }
    Ok(out)
}

struct Parser {
    toks: Vec<(usize, Tok)>,
    at: usize,
    end: usize,
}

impl Parser {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.at).map(|(_, t)| t)
    }

    fn pos(&self) -> usize {
        self.toks.get(self.at).map_or(self.end, |&(p, _)| p)
    }

    fn keyword(&self, kw: &str) -> bool {
        matches!(self.peek(), Some(Tok::Word(w)) if w.eq_ignore_ascii_case(kw))
    }

    fn or(&mut self) -> Result<Expr, String> {
        let mut e = self.and()?;
        while self.keyword("or") {
            self.at += 1;
            e = Expr::Or(Box::new(e), Box::new(self.and()?));
        }
        Ok(e)
    }

    fn and(&mut self) -> Result<Expr, String> {
        let mut e = self.not()?;
        while self.keyword("and") {
            self.at += 1;
            e = Expr::And(Box::new(e), Box::new(self.not()?));
        }
        Ok(e)
    }

    fn not(&mut self) -> Result<Expr, String> {
        if self.keyword("not") {
            self.at += 1;
            return Ok(Expr::Not(Box::new(self.not()?)));
        }
        self.primary()
    }

    fn primary(&mut self) -> Result<Expr, String> {
        if self.peek() == Some(&Tok::LParen) {
            self.at += 1;
            let e = self.or()?;
            if self.peek() != Some(&Tok::RParen) {
                return Err(format!("expected ')' at position {}", self.pos()));
            }
            self.at += 1;
            return Ok(e);
        }
        self.comparison()
    }

    fn comparison(&mut self) -> Result<Expr, String> {
        let at = self.pos();
        let name = match self.peek() {
            Some(Tok::Word(w)) => w.clone(),
            _ => return Err(format!("expected a field name at position {at}")),
        };
        // `header.NAME` compares as text
        let header = name.get(..7).filter(|p| p.eq_ignore_ascii_case("header.")).map(|_| name[7..].to_ascii_lowercase());
        let field = match &header {
            Some(h) if !h.is_empty() => Some(Field::Word),
            _ => Field::parse(&name),
        };
        let field = field.ok_or_else(|| {
            format!(
                "unknown field '{name}' at position {at}; use status, size, words, lines, time, type, title, redirect, body, word or header.NAME"
            )
        })?;
        self.at += 1;
        let op_at = self.pos();
        let op = match self.peek() {
            Some(Tok::Op(op)) => *op,
            _ => return Err(format!("expected an operator after '{name}' at position {op_at}")),
        };
        self.at += 1;
        let val_at = self.pos();
        let (raw, quoted) = match self.peek() {
            Some(Tok::Word(w)) => (w.clone(), false),
            Some(Tok::Str(s)) => (s.clone(), true),
            _ => return Err(format!("expected a value after the operator at position {val_at}")),
        };
        self.at += 1;
        let rhs = value(field, op, &raw, quoted).map_err(|e| format!("{e} (position {val_at})"))?;
        Ok(match header {
            Some(h) => Expr::Header(h, op, rhs),
            None => Expr::Cmp(field, op, rhs),
        })
    }
}

fn value(field: Field, op: Op, raw: &str, _quoted: bool) -> Result<Rhs, String> {
    if field.numeric() {
        return match op {
            Op::Match | Op::NoMatch => Err("'~' needs a text field, but this one is a number".to_string()),
            Op::Eq | Op::Ne => {
                if let Some((a, b)) = raw.split_once('-') {
                    let (a, b) = (num(a)?, num(b)?);
                    if a > b {
                        return Err(format!("the range '{raw}' runs backwards"));
                    }
                    Ok(Rhs::Range(a, b))
                } else {
                    Ok(Rhs::Num(num(raw)?))
                }
            }
            _ => Ok(Rhs::Num(num(raw)?)),
        };
    }
    match op {
        Op::Eq | Op::Ne => Ok(Rhs::Text(raw.to_string())),
        Op::Match | Op::NoMatch => Regex::new(raw).map(Rhs::Re).map_err(|e| format!("bad regular expression '{raw}': {e}")),
        _ => Err("'<' and '>' need a number field".to_string()),
    }
}

fn num(s: &str) -> Result<u64, String> {
    s.trim().parse().map_err(|_| format!("'{s}' is not a whole number"))
}

pub fn parse(src: &str) -> Result<Expr, String> {
    let toks = tokenize(src)?;
    if toks.is_empty() {
        return Err("the expression is empty".to_string());
    }
    let mut p = Parser { toks, at: 0, end: src.len() };
    let e = p.or()?;
    if p.at < p.toks.len() {
        return Err(format!("unexpected '{}' at position {}", src[p.pos()..].split_whitespace().next().unwrap_or(""), p.pos()));
    }
    Ok(e)
}

/// `200,301-399` becomes `(field = 200 or field = 301-399)`. Only digits, commas and
/// dashes are accepted, so nothing else can be smuggled into the expression.
pub fn list_expr(field: &str, list: &str) -> Result<Expr, String> {
    let items: Vec<&str> = list.split(',').map(str::trim).filter(|s| !s.is_empty()).collect();
    if items.is_empty() {
        return Err(format!("the list for '{field}' is empty"));
    }
    for it in &items {
        if !it.chars().all(|c| c.is_ascii_digit() || c == '-') {
            return Err(format!("'{it}' is not a number or a range like 200-299"));
        }
    }
    parse(&format!("({})", items.iter().map(|i| format!("{field} = {i}")).collect::<Vec<_>>().join(" or ")))
}

/// All the user's matches and filters. A hit is shown when every match is true and no
/// filter is true. With none given, every hit is shown.
#[derive(Debug, Clone, Default)]
pub struct Filter {
    matches: Vec<Expr>,
    filters: Vec<Expr>,
}

impl Filter {
    pub fn add_match(&mut self, e: Expr) {
        self.matches.push(e);
    }

    pub fn add_filter(&mut self, e: Expr) {
        self.filters.push(e);
    }

    pub fn is_empty(&self) -> bool {
        self.matches.is_empty() && self.filters.is_empty()
    }

    pub fn keep(&self, v: &View) -> bool {
        self.matches.iter().all(|e| e.eval(v)) && !self.filters.iter().any(|e| e.eval(v))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view() -> View<'static> {
        View {
            status: 403,
            size: 243,
            words: 20,
            lines: 5,
            time_ms: 120,
            content_type: "text/html",
            title: "Forbidden",
            redirect: "",
            body: "denied for you",
            word: "admin",
            headers: &[],
        }
    }

    fn ev(src: &str) -> bool {
        parse(src).unwrap().eval(&view())
    }

    #[test]
    fn numbers_and_ranges() {
        assert!(ev("status = 403"));
        assert!(!ev("status = 200"));
        assert!(ev("status = 400-499"));
        assert!(ev("status != 200-299"));
        assert!(ev("size > 200 and size <= 243"));
        assert!(ev("lines < 6"));
    }

    #[test]
    fn text_and_regex() {
        assert!(ev("title = Forbidden"));
        assert!(ev(r#"title = "Forbidden""#));
        assert!(ev("type = TEXT/HTML"));
        assert!(ev(r#"body ~ "denied""#));
        assert!(ev(r#"body !~ "welcome""#));
        assert!(ev("word = admin"));
        assert!(ev(r#"title ~ "(?i)^forb""#));
    }

    #[test]
    fn precedence_and_parentheses() {
        // and binds tighter than or
        assert!(ev("status = 200 and size = 1 or status = 403"));
        assert!(!ev("status = 200 and (size = 1 or status = 403)"));
        assert!(ev("not status = 200"));
        assert!(ev("not (status = 200 or status = 404)"));
        assert!(ev("NOT status = 200 AND status = 403"));
    }

    #[test]
    fn the_plan_example_expressions() {
        assert!(ev("status = 403 and size = 243"));
        assert!(ev(r#"(status = 200 and not body ~ "error") or status = 403"#));
    }

    #[test]
    fn quotes_can_hold_operators_and_escapes() {
        let v = View { title: r#"a "b" = c"#, ..view() };
        assert!(parse(r#"title = 'a "b" = c'"#).unwrap().eval(&v));
        assert!(parse(r#"title = "a \"b\" = c""#).unwrap().eval(&v));
    }

    #[test]
    fn errors_say_where() {
        for (src, needle) in [
            ("", "empty"),
            ("stat = 200", "unknown field 'stat' at position 0"),
            ("status 200", "expected an operator"),
            ("status =", "expected a value"),
            ("status = abc", "not a whole number"),
            ("status = 300-200", "backwards"),
            ("status ~ 2", "text field"),
            ("title < 3", "number field"),
            ("(status = 200", "expected ')'"),
            ("status = 200 )", "unexpected ')'"),
            ("status = 200 or", "expected a field name"),
            ("title ~ \"(\"", "bad regular expression"),
            ("title = \"open", "never closed"),
            ("status ! 200", "unexpected '!'"),
        ] {
            let e = parse(src).unwrap_err();
            assert!(e.contains(needle), "{src:?} gave {e:?}, wanted {needle:?}");
        }
    }

    #[test]
    fn list_sugar() {
        let e = list_expr("status", "200, 301-399").unwrap();
        assert!(e.eval(&View { status: 350, ..view() }));
        assert!(e.eval(&View { status: 200, ..view() }));
        assert!(!e.eval(&View { status: 404, ..view() }));
        // response time in milliseconds
        assert!(parse("time > 100").unwrap().eval(&view()));
        assert!(!parse("time >= 121").unwrap().eval(&view()));
        assert!(parse("time = 100-200").unwrap().eval(&view()));
        assert!(list_expr("status", "200 or 1=1").is_err());
        assert!(list_expr("status", "").is_err());
    }

    #[test]
    fn filter_semantics() {
        let mut f = Filter::default();
        assert!(f.keep(&view()), "no rules shows everything");
        f.add_match(parse("status = 403").unwrap());
        assert!(f.keep(&view()));
        f.add_filter(parse("size = 243").unwrap());
        assert!(!f.keep(&view()), "a filter that is true hides the hit");
        let mut g = Filter::default();
        g.add_match(parse("status = 200").unwrap());
        assert!(!g.keep(&view()), "a match that is false hides the hit");
    }

    #[test]
    fn body_regex_flag() {
        let e = Expr::body_regex("den(y|ied)").unwrap();
        assert!(e.eval(&view()));
        assert!(Expr::body_regex("(").is_err());
    }
}
