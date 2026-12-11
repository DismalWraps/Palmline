// SPDX-License-Identifier: GPL-3.0-or-later
//! The licence rule: a mod's `license` is an SPDX expression that a
//! GPL-3.0 work may take in.
//!
//! - `A OR B` is accepted when either side is; `A AND B` when both are;
//!   `A WITH e` when `A` is and `e` is a known exception (exceptions only
//!   add permissions); `A+` means "A or later".
//! - Licence ids and exception ids compare without regard to case, as SPDX
//!   says; the operators may be all upper or all lower case.
//! - `LicenseRef-…`, `DocumentRef-…` and any id not on the list are not
//!   accepted: nobody can tell whether they are compatible.

/// Licences a GPL-3.0-or-later combined work may contain (lower case).
/// Sources: the FSF's list of GPL-compatible licences and the GPL's own
/// "or later" and conversion clauses (LGPL-2.1 §3, AGPL-3.0 §13).
const COMPATIBLE: &[&str] = &[
    "gpl-3.0-or-later",
    "gpl-3.0-only",
    "gpl-3.0",
    "gpl-2.0-or-later",
    "lgpl-3.0-or-later",
    "lgpl-3.0-only",
    "lgpl-3.0",
    "lgpl-2.1-or-later",
    "lgpl-2.1-only",
    "lgpl-2.1",
    "agpl-3.0-or-later",
    "agpl-3.0-only",
    "agpl-3.0",
    "mit",
    "mit-0",
    "x11",
    "bsd-2-clause",
    "bsd-3-clause",
    "0bsd",
    "isc",
    "zlib",
    "apache-2.0",
    "mpl-2.0",
    "unlicense",
    "cc0-1.0",
    "bsl-1.0",
    "artistic-2.0",
    "ncsa",
    "upl-1.0",
];

/// Ids that are compatible only with their "or later" (`+`): the `+` form
/// of these is accepted, the bare id is not (GPL-2.0 alone is GPL-2.0-only).
const OR_LATER_BASES: &[&str] = &["gpl-2.0", "gpl-3.0", "lgpl-2.1", "lgpl-3.0", "agpl-3.0"];

/// Exceptions (`WITH`) that only add permissions (lower case).
const EXCEPTIONS: &[&str] = &[
    "classpath-exception-2.0",
    "llvm-exception",
    "gcc-exception-2.0",
    "gcc-exception-3.1",
    "autoconf-exception-2.0",
    "autoconf-exception-3.0",
    "bison-exception-2.2",
    "font-exception-2.0",
    "libtool-exception",
    "openjdk-assembly-exception-1.0",
    "qt-gpl-exception-1.0",
    "universal-foss-exception-1.0",
    "swift-exception",
];

/// Why a licence expression is not accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LicenseError {
    /// Nothing given.
    Empty,
    /// Not an SPDX expression.
    Syntax(String),
    /// Valid, but not compatible: the ids that are not.
    NotCompatible(Vec<String>),
}

impl std::fmt::Display for LicenseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LicenseError::Empty => f.write_str("no licence is named"),
            LicenseError::Syntax(why) => write!(f, "not an SPDX licence expression: {why}"),
            LicenseError::NotCompatible(ids) => write!(
                f,
                "not compatible with GPL-3.0 (or not known to be): {}; name an SPDX licence a GPL-3.0 work may take in, \
                 such as GPL-3.0-or-later or MIT",
                ids.join(", ")
            ),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Open,
    Close,
    And,
    Or,
    With,
    Id(String),
}

fn tokens(expr: &str) -> Result<Vec<Token>, LicenseError> {
    let mut out = Vec::new();
    let mut chars = expr.char_indices().peekable();
    while let Some(&(at, c)) = chars.peek() {
        match c {
            c if c.is_whitespace() => {
                chars.next();
            }
            '(' => {
                chars.next();
                out.push(Token::Open);
            }
            ')' => {
                chars.next();
                out.push(Token::Close);
            }
            c if c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '+' | ':') => {
                let mut end = at;
                while let Some(&(i, c)) = chars.peek() {
                    if c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '+' | ':') {
                        end = i + c.len_utf8();
                        chars.next();
                    } else {
                        break;
                    }
                }
                let word = &expr[at..end];
                out.push(match word {
                    "AND" | "and" => Token::And,
                    "OR" | "or" => Token::Or,
                    "WITH" | "with" => Token::With,
                    _ => Token::Id(word.to_owned()),
                });
            }
            other => return Err(LicenseError::Syntax(format!("unexpected character {other:?}"))),
        }
    }
    Ok(out)
}

/// The verdict on a part of the expression: the ids that make it
/// incompatible (empty: compatible).
struct Parser {
    tokens: Vec<Token>,
    at: usize,
}

impl Parser {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.at)
    }

    fn next(&mut self) -> Option<Token> {
        let t = self.tokens.get(self.at).cloned();
        self.at += 1;
        t
    }

    /// `or := and (OR and)*`: compatible if any alternative is.
    fn or(&mut self) -> Result<Vec<String>, LicenseError> {
        let mut bad = self.and()?;
        while self.peek() == Some(&Token::Or) {
            self.next();
            let other = self.and()?;
            if bad.is_empty() || other.is_empty() {
                bad.clear();
            } else {
                bad.extend(other);
            }
        }
        Ok(bad)
    }

    /// `and := term (AND term)*`: compatible if every part is.
    fn and(&mut self) -> Result<Vec<String>, LicenseError> {
        let mut bad = self.term()?;
        while self.peek() == Some(&Token::And) {
            self.next();
            bad.extend(self.term()?);
        }
        Ok(bad)
    }

    /// `term := '(' or ')' | id [WITH exception]`.
    fn term(&mut self) -> Result<Vec<String>, LicenseError> {
        match self.next() {
            Some(Token::Open) => {
                let bad = self.or()?;
                match self.next() {
                    Some(Token::Close) => Ok(bad),
                    _ => Err(LicenseError::Syntax("a '(' is not closed".to_owned())),
                }
            }
            Some(Token::Id(id)) => {
                let mut bad = if id_compatible(&id) { Vec::new() } else { vec![id.clone()] };
                if self.peek() == Some(&Token::With) {
                    self.next();
                    match self.next() {
                        Some(Token::Id(exception)) => {
                            if !EXCEPTIONS.contains(&exception.to_ascii_lowercase().as_str()) {
                                bad.push(format!("{id} WITH {exception}"));
                            }
                        }
                        _ => return Err(LicenseError::Syntax("WITH is not followed by an exception id".to_owned())),
                    }
                }
                Ok(bad)
            }
            Some(other) => Err(LicenseError::Syntax(format!("{other:?} where a licence id belongs"))),
            None => Err(LicenseError::Syntax("the expression ends early".to_owned())),
        }
    }
}

fn id_compatible(id: &str) -> bool {
    let lower = id.to_ascii_lowercase();
    if lower.starts_with("licenseref-") || lower.starts_with("documentref-") {
        return false;
    }
    if let Some(base) = lower.strip_suffix('+') {
        return OR_LATER_BASES.contains(&base) || COMPATIBLE.contains(&base);
    }
    COMPATIBLE.contains(&lower.as_str())
}

/// Checks a licence expression against the rule.
pub fn check(expr: &str) -> Result<(), LicenseError> {
    if expr.trim().is_empty() {
        return Err(LicenseError::Empty);
    }
    let tokens = tokens(expr)?;
    let mut parser = Parser { tokens, at: 0 };
    let bad = parser.or()?;
    if parser.at < parser.tokens.len() {
        return Err(LicenseError::Syntax(format!("{:?} after the end of the expression", parser.tokens[parser.at])));
    }
    if bad.is_empty() { Ok(()) } else { Err(LicenseError::NotCompatible(bad)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpl3_and_permissive_licences_are_accepted() {
        for ok in [
            "GPL-3.0-or-later",
            "GPL-3.0-only",
            "gpl-3.0-or-later",
            "MIT",
            "MIT OR Apache-2.0",
            "BSD-3-Clause",
            "Zlib AND ISC",
            "GPL-2.0-or-later",
            "GPL-2.0+",
            "LGPL-2.1-only",
            "(MIT AND BSD-2-Clause) OR GPL-2.0-only",
            "GPL-3.0-or-later WITH Classpath-exception-2.0",
            "mit or apache-2.0",
            "MPL-2.0",
        ] {
            assert_eq!(check(ok), Ok(()), "{ok}");
        }
    }

    #[test]
    fn gpl2_only_proprietary_and_unknown_licences_are_refused() {
        for (bad, culprit) in [
            ("GPL-2.0-only", "GPL-2.0-only"),
            ("GPL-2.0", "GPL-2.0"),
            ("LicenseRef-Proprietary", "LicenseRef-Proprietary"),
            ("CC-BY-NC-4.0", "CC-BY-NC-4.0"),
            ("MIT AND GPL-2.0-only", "GPL-2.0-only"),
            ("GPL-3.0-or-later WITH Some-Unknown-exception", "GPL-3.0-or-later WITH Some-Unknown-exception"),
        ] {
            match check(bad) {
                Err(LicenseError::NotCompatible(ids)) => assert!(ids.iter().any(|i| i == culprit), "{bad}: {ids:?}"),
                other => panic!("{bad}: {other:?}"),
            }
        }
    }

    #[test]
    fn an_or_needs_only_one_good_side_and_an_and_needs_both() {
        assert_eq!(check("GPL-2.0-only OR MIT"), Ok(()));
        assert_eq!(check("LicenseRef-x OR LicenseRef-y"), Err(LicenseError::NotCompatible(vec!["LicenseRef-x".into(), "LicenseRef-y".into()])));
        assert!(check("MIT AND LicenseRef-x").is_err());
    }

    #[test]
    fn malformed_expressions_are_syntax_errors() {
        assert_eq!(check(""), Err(LicenseError::Empty));
        assert_eq!(check("   "), Err(LicenseError::Empty));
        for bad in ["MIT OR", "(MIT", "MIT)", "AND MIT", "MIT WITH", "MIT / Apache-2.0", "MIT MIT", "All rights reserved"] {
            assert!(matches!(check(bad), Err(LicenseError::Syntax(_))), "{bad}: {:?}", check(bad));
        }
    }
}
