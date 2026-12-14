// SPDX-License-Identifier: GPL-3.0-only
//! A small backtracking regular expression matcher for a catalog question's `valid_chars` (no regex
//! crate for one check). It knows what those patterns use: literals, `.`, classes (`[a-z0-9_-]`,
//! `[^…]`), `\d \w \s` and their negations, escapes, groups (`(…)`, `(?:…)`), alternation, anchors
//! (`^ $ \A \Z \b`) and quantifiers (`* + ? {n} {n,} {n,m}`, lazy or not). A pattern it can't read
//! gives None, and then nothing is checked (TrueNAS checks again anyway).

#[derive(Clone, Debug)]
enum Node {
    Char(char),
    Any,
    Class(Vec<ClassItem>, bool),
    Start,
    End,
    WordBoundary(bool),
    Group(Box<Node>),
    Alt(Vec<Node>),
    Concat(Vec<Node>),
    Repeat(Box<Node>, usize, Option<usize>),
}

#[derive(Clone, Debug)]
enum ClassItem {
    Range(char, char),
    Digit(bool),
    Word(bool),
    Space(bool),
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

impl ClassItem {
    fn matches(&self, c: char) -> bool {
        match self {
            ClassItem::Range(a, b) => *a <= c && c <= *b,
            ClassItem::Digit(neg) => c.is_ascii_digit() != *neg,
            ClassItem::Word(neg) => is_word(c) != *neg,
            ClassItem::Space(neg) => c.is_whitespace() != *neg,
        }
    }
}

use std::cell::Cell;

pub struct Regex {
    root: Node,
}

struct Parser<'a> {
    s: &'a [char],
    i: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<char> {
        self.s.get(self.i).copied()
    }
    fn next(&mut self) -> Option<char> {
        let c = self.peek();
        self.i += 1;
        c
    }
    fn alt(&mut self) -> Option<Node> {
        let mut alts = vec![self.concat()?];
        while self.peek() == Some('|') {
            self.i += 1;
            alts.push(self.concat()?);
        }
        Some(if alts.len() == 1 { alts.pop()? } else { Node::Alt(alts) })
    }
    fn concat(&mut self) -> Option<Node> {
        let mut items = vec![];
        while let Some(c) = self.peek() {
            if c == '|' || c == ')' {
                break;
            }
            let atom = self.atom()?;
            items.push(self.quant(atom)?);
        }
        Some(Node::Concat(items))
    }
    fn number(&mut self) -> Option<usize> {
        let start = self.i;
        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            self.i += 1;
        }
        if start == self.i {
            return None;
        }
        self.s[start..self.i].iter().collect::<String>().parse().ok()
    }
    fn quant(&mut self, atom: Node) -> Option<Node> {
        let (min, max) = match self.peek() {
            Some('*') => (0, None),
            Some('+') => (1, None),
            Some('?') => (0, Some(1)),
            Some('{') => {
                let save = self.i;
                self.i += 1;
                let Some(n) = self.number() else {
                    // A literal "{".
                    self.i = save;
                    return Some(atom);
                };
                let r = if self.peek() == Some(',') {
                    self.i += 1;
                    let m = self.number();
                    (n, m)
                } else {
                    (n, Some(n))
                };
                if self.peek() != Some('}') {
                    return None;
                }
                r
            }
            _ => return Some(atom),
        };
        self.i += 1;
        if self.peek() == Some('?') || self.peek() == Some('+') {
            self.i += 1;
        }
        if matches!(atom, Node::Start | Node::End) {
            return None;
        }
        Some(Node::Repeat(Box::new(atom), min, max))
    }
    fn escape(&mut self) -> Option<Result<ClassItem, char>> {
        let c = self.next()?;
        Some(match c {
            'd' => Ok(ClassItem::Digit(false)),
            'D' => Ok(ClassItem::Digit(true)),
            'w' => Ok(ClassItem::Word(false)),
            'W' => Ok(ClassItem::Word(true)),
            's' => Ok(ClassItem::Space(false)),
            'S' => Ok(ClassItem::Space(true)),
            'n' => Err('\n'),
            't' => Err('\t'),
            'r' => Err('\r'),
            c if c.is_ascii_alphanumeric() => return None,
            c => Err(c),
        })
    }
    fn atom(&mut self) -> Option<Node> {
        let c = self.next()?;
        Some(match c {
            '.' => Node::Any,
            '^' => Node::Start,
            '$' => Node::End,
            '(' => {
                if self.peek() == Some('?') {
                    self.i += 1;
                    if self.next()? != ':' {
                        return None;
                    }
                }
                let inner = self.alt()?;
                if self.next()? != ')' {
                    return None;
                }
                Node::Group(Box::new(inner))
            }
            '[' => self.class()?,
            '\\' => match self.peek()? {
                'A' => {
                    self.i += 1;
                    Node::Start
                }
                'Z' | 'z' => {
                    self.i += 1;
                    Node::End
                }
                'b' => {
                    self.i += 1;
                    Node::WordBoundary(true)
                }
                'B' => {
                    self.i += 1;
                    Node::WordBoundary(false)
                }
                _ => match self.escape()? {
                    Ok(item) => Node::Class(vec![item], false),
                    Err(ch) => Node::Char(ch),
                },
            },
            '*' | '+' | '?' | ')' => return None,
            c => Node::Char(c),
        })
    }
    fn class(&mut self) -> Option<Node> {
        let mut neg = false;
        if self.peek() == Some('^') {
            neg = true;
            self.i += 1;
        }
        let mut items = vec![];
        let mut first = true;
        loop {
            let c = self.next()?;
            if c == ']' && !first {
                break;
            }
            first = false;
            let lo = if c == '\\' {
                match self.escape()? {
                    Ok(item) => {
                        items.push(item);
                        continue;
                    }
                    Err(ch) => ch,
                }
            } else {
                c
            };
            if self.peek() == Some('-') && self.s.get(self.i + 1).is_some_and(|&n| n != ']') {
                self.i += 1;
                let mut hi = self.next()?;
                if hi == '\\' {
                    hi = self.escape()?.err()?;
                }
                if hi < lo {
                    return None;
                }
                items.push(ClassItem::Range(lo, hi));
            } else {
                items.push(ClassItem::Range(lo, lo));
            }
        }
        Some(Node::Class(items, neg))
    }
}

impl Regex {
    pub fn new(pattern: &str) -> Option<Regex> {
        let chars: Vec<char> = pattern.chars().collect();
        let mut p = Parser { s: &chars, i: 0 };
        let root = p.alt()?;
        if p.i != chars.len() {
            return None;
        }
        Some(Regex { root })
    }

    /// Whether the pattern matches at the very start of `text` (Python's re.match).
    pub fn matches_start(&self, text: &str) -> bool {
        let chars: Vec<char> = text.chars().collect();
        let steps = Cell::new(0usize);
        m(&self.root, &chars, 0, &steps, &mut |_| true)
    }
}

/// Matches `n` at `pos`, then calls `k` with the end position; true when the whole thing matched.
/// `steps` caps the work, so a pathological pattern can't freeze the form (then: no match).
fn m(n: &Node, s: &[char], pos: usize, steps: &Cell<usize>, k: &mut dyn FnMut(usize) -> bool) -> bool {
    steps.set(steps.get() + 1);
    if steps.get() > 200_000 {
        return false;
    }
    match n {
        Node::Char(c) => s.get(pos) == Some(c) && k(pos + 1),
        Node::Any => s.get(pos).is_some_and(|&c| c != '\n') && k(pos + 1),
        Node::Class(items, neg) => s.get(pos).is_some_and(|&c| items.iter().any(|i| i.matches(c)) != *neg) && k(pos + 1),
        Node::Start => pos == 0 && k(pos),
        Node::End => (pos == s.len() || (pos + 1 == s.len() && s[pos] == '\n')) && k(pos),
        Node::WordBoundary(want) => {
            let before = pos > 0 && is_word(s[pos - 1]);
            let after = s.get(pos).is_some_and(|&c| is_word(c));
            ((before != after) == *want) && k(pos)
        }
        Node::Group(inner) => m(inner, s, pos, steps, k),
        Node::Alt(alts) => alts.iter().any(|a| m(a, s, pos, steps, k)),
        Node::Concat(items) => concat(items, s, pos, steps, k),
        Node::Repeat(inner, min, max) => repeat(inner, *min, *max, 0, s, pos, steps, k),
    }
}

fn concat(items: &[Node], s: &[char], pos: usize, steps: &Cell<usize>, k: &mut dyn FnMut(usize) -> bool) -> bool {
    match items.split_first() {
        None => k(pos),
        Some((first, rest)) => m(first, s, pos, steps, &mut |p| concat(rest, s, p, steps, k)),
    }
}

#[allow(clippy::too_many_arguments)]
fn repeat(inner: &Node, min: usize, max: Option<usize>, count: usize, s: &[char], pos: usize, steps: &Cell<usize>, k: &mut dyn FnMut(usize) -> bool) -> bool {
    steps.set(steps.get() + 1);
    if steps.get() > 200_000 {
        return false;
    }
    // Greedy: one more first, then stop here.
    if max.is_none_or(|mx| count < mx) {
        let more = m(inner, s, pos, steps, &mut |p| p != pos && repeat(inner, min, max, count + 1, s, p, steps, k));
        if more {
            return true;
        }
    }
    count >= min && k(pos)
}

#[cfg(test)]
mod tests {
    use super::Regex;

    fn re(p: &str) -> Regex {
        Regex::new(&format!("^(?:{p})")).unwrap()
    }

    #[test]
    fn common_valid_chars() {
        assert!(re("[a-zA-Z0-9]+$").matches_start("abc123"));
        assert!(!re("[a-zA-Z0-9]+$").matches_start("abc 123"));
        assert!(re(r"^[\w.-]+$").matches_start("my-app.v2"));
        assert!(!re(r"^[\w.-]+$").matches_start("my app"));
        assert!(re(r"\d{2,4}").matches_start("123"));
        assert!(!re(r"\d{2,4}$").matches_start("12345"));
        assert!(re("(http|https)://.*").matches_start("https://x"));
        assert!(!re("(http|https)://.*").matches_start("ftp://x"));
        assert!(re("[^/]+").matches_start("abc"));
        assert!(!re("[^/]+").matches_start("/abc"));
        assert!(re("a?b").matches_start("b"));
        assert!(re(r"^\S+$").matches_start("abc"));
        assert!(!re(r"^\S+$").matches_start("a c"));
        // Only the start has to match (re.match).
        assert!(re("[a-z]").matches_start("a!!"));
        assert!(re("[a-z-]+$").matches_start("a-b"));
        assert!(re(r"[\-a]+$").matches_start("-a"));
    }

    #[test]
    fn bad_patterns_are_none() {
        assert!(Regex::new("(abc").is_none());
        assert!(Regex::new("[abc").is_none());
        assert!(Regex::new("*a").is_none());
        assert!(Regex::new("(?P<x>a)").is_none());
    }

    #[test]
    fn pathological_patterns_stop() {
        let r = re("(a*)*b");
        assert!(!r.matches_start(&"a".repeat(40)));
    }
}
