//! A small shell lexer for the Auto-mode rules. It splits a command line into
//! pipelines of simple commands, with quotes removed, redirects pulled out and
//! command substitutions kept as text so they can be checked too. It is not a
//! full shell parser: anything it can't follow is an error, and an error means
//! the rules don't decide.

/// One word of a command, after quote removal.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Word {
    /// The text with quotes removed; `$` expansions are kept as written.
    pub text: String,
    /// Has `$NAME`, `${…}` or `$((…))` expansions.
    pub expands: bool,
    /// Has unquoted glob characters (`*`, `?`, `[`).
    pub glob: bool,
    /// Commands substituted into the word: `$(…)`, backticks, `<(…)`, `>(…)`.
    pub substs: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RedirectKind {
    /// `>`, `>>`, `>|`, `&>`, `&>>`, `>&file`: writes to the target.
    Out,
    /// `<`, `<>`: reads the target.
    In,
    /// `>&2`, `<&0`, `2>&-`: copies or closes a descriptor; no target.
    Dup,
    /// `<<`, `<<-`, `<<<`: input written inline.
    Heredoc,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Redirect {
    pub kind: RedirectKind,
    /// The file (or heredoc delimiter); `None` for `Dup`.
    pub target: Option<Word>,
}

/// A simple command: words and redirects.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Command {
    pub words: Vec<Word>,
    pub redirects: Vec<Redirect>,
}

/// Commands joined by `|`: each one's output feeds the next.
pub type Pipeline = Vec<Command>;

/// Splits `src` into pipelines (separated by `;`, `&&`, `||`, `&`, newlines
/// and subshell parentheses).
pub fn parse(src: &str) -> Result<Vec<Pipeline>, String> {
    Lexer {
        chars: src.chars().collect(),
        ..Lexer::default()
    }
    .run()
}

#[derive(Default)]
struct Lexer {
    chars: Vec<char>,
    i: usize,
    pipelines: Vec<Pipeline>,
    pipeline: Pipeline,
    command: Command,
    word: Option<Word>,
    /// A redirect whose target is the next word.
    redirect: Option<RedirectKind>,
}

impl Lexer {
    fn run(mut self) -> Result<Vec<Pipeline>, String> {
        while let Some(c) = self.peek(0) {
            self.i += 1;
            match c {
                '\n' | ';' => self.end_pipeline()?,
                ' ' | '\t' | '\r' => self.finish_word(),
                '&' => match self.peek(0) {
                    Some('&') => {
                        self.i += 1;
                        self.end_pipeline()?;
                    }
                    Some('>') => {
                        self.i += 1;
                        if self.peek(0) == Some('>') {
                            self.i += 1;
                        }
                        self.start_redirect(RedirectKind::Out)?;
                    }
                    _ => self.end_pipeline()?,
                },
                '|' => match self.peek(0) {
                    Some('|') => {
                        self.i += 1;
                        self.end_pipeline()?;
                    }
                    Some('&') => {
                        self.i += 1;
                        self.end_command()?;
                    }
                    _ => self.end_command()?,
                },
                '(' | ')' => self.end_pipeline()?,
                '#' if self.word.is_none() => {
                    while self.peek(0).is_some_and(|c| c != '\n') {
                        self.i += 1;
                    }
                }
                '\'' => {
                    let text = self.until('\'')?;
                    self.word().text.push_str(&text);
                }
                '"' => self.double_quoted()?,
                '\\' => match self.peek(0) {
                    Some('\n') => self.i += 1,
                    Some(c) => {
                        self.i += 1;
                        self.word().text.push(c);
                    }
                    None => self.word().text.push('\\'),
                },
                '$' => self.dollar()?,
                '`' => self.backtick()?,
                '<' | '>' if self.peek(0) == Some('(') => {
                    self.i += 1;
                    let inner = self.balanced()?;
                    let word = self.word();
                    word.text.push_str(&format!("{c}({inner})"));
                    word.substs.push(inner);
                }
                '<' | '>' => self.redirect_operator(c)?,
                c => {
                    let word = self.word();
                    word.glob |= matches!(c, '*' | '?' | '[');
                    word.text.push(c);
                }
            }
        }
        self.end_pipeline()?;
        Ok(self.pipelines)
    }

    fn peek(&self, ahead: usize) -> Option<char> {
        self.chars.get(self.i + ahead).copied()
    }

    /// The word being built, started if needed.
    fn word(&mut self) -> &mut Word {
        self.word.get_or_insert_with(Word::default)
    }

    fn finish_word(&mut self) {
        let Some(word) = self.word.take() else {
            return;
        };
        match self.redirect.take() {
            Some(kind) => self.command.redirects.push(Redirect {
                kind,
                target: Some(word),
            }),
            None => self.command.words.push(word),
        }
    }

    fn end_command(&mut self) -> Result<(), String> {
        self.finish_word();
        if self.redirect.is_some() {
            return Err("A redirect has no target.".into());
        }
        let command = std::mem::take(&mut self.command);
        if !command.words.is_empty() || !command.redirects.is_empty() {
            self.pipeline.push(command);
        }
        Ok(())
    }

    fn end_pipeline(&mut self) -> Result<(), String> {
        self.end_command()?;
        let pipeline = std::mem::take(&mut self.pipeline);
        if !pipeline.is_empty() {
            self.pipelines.push(pipeline);
        }
        Ok(())
    }

    /// Text up to the closing `end`, which is consumed.
    fn until(&mut self, end: char) -> Result<String, String> {
        let mut text = String::new();
        while let Some(c) = self.peek(0) {
            self.i += 1;
            if c == end {
                return Ok(text);
            }
            text.push(c);
        }
        Err(format!("Unclosed `{end}`."))
    }

    fn double_quoted(&mut self) -> Result<(), String> {
        self.word();
        while let Some(c) = self.peek(0) {
            self.i += 1;
            match c {
                '"' => return Ok(()),
                '\\' => match self.peek(0) {
                    Some(next @ ('$' | '`' | '"' | '\\')) => {
                        self.i += 1;
                        self.word().text.push(next);
                    }
                    Some('\n') => self.i += 1,
                    _ => self.word().text.push('\\'),
                },
                '$' => self.dollar()?,
                '`' => self.backtick()?,
                c => self.word().text.push(c),
            }
        }
        Err("Unclosed `\"`.".into())
    }

    /// After a `$`: a substitution, an expansion, or a plain dollar sign.
    fn dollar(&mut self) -> Result<(), String> {
        match self.peek(0) {
            Some('(') if self.peek(1) == Some('(') => {
                self.i += 1;
                let inner = self.balanced()?;
                let word = self.word();
                word.text.push_str(&format!("$({inner})"));
                word.expands = true;
            }
            Some('(') => {
                self.i += 1;
                let inner = self.balanced()?;
                let word = self.word();
                word.text.push_str(&format!("$({inner})"));
                word.substs.push(inner);
            }
            Some('{') => {
                self.i += 1;
                let inner = self.until('}')?;
                let word = self.word();
                word.text.push_str(&format!("${{{inner}}}"));
                word.expands = true;
            }
            Some('\'') => {
                // ANSI-C quoting: close enough to treat as a literal.
                self.i += 1;
                let mut text = String::new();
                loop {
                    match self.peek(0) {
                        None => return Err("Unclosed `$'`.".into()),
                        Some('\'') => {
                            self.i += 1;
                            break;
                        }
                        Some('\\') => {
                            text.push('\\');
                            if let Some(next) = self.peek(1) {
                                text.push(next);
                            }
                            self.i += 2;
                        }
                        Some(c) => {
                            text.push(c);
                            self.i += 1;
                        }
                    }
                }
                self.word().text.push_str(&text);
            }
            Some(c) if c.is_ascii_alphanumeric() || "_?$#@*!-".contains(c) => {
                let mut name = String::from(c);
                self.i += 1;
                if c.is_ascii_alphabetic() || c == '_' {
                    while let Some(c) = self
                        .peek(0)
                        .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
                    {
                        name.push(c);
                        self.i += 1;
                    }
                }
                let word = self.word();
                word.text.push('$');
                word.text.push_str(&name);
                word.expands = true;
            }
            _ => self.word().text.push('$'),
        }
        Ok(())
    }

    fn backtick(&mut self) -> Result<(), String> {
        let mut inner = String::new();
        loop {
            match self.peek(0) {
                None => return Err("Unclosed backtick.".into()),
                Some('`') => {
                    self.i += 1;
                    break;
                }
                Some('\\') if self.peek(1) == Some('`') => {
                    inner.push('`');
                    self.i += 2;
                }
                Some(c) => {
                    inner.push(c);
                    self.i += 1;
                }
            }
        }
        let word = self.word();
        word.text.push_str(&format!("`{inner}`"));
        word.substs.push(inner);
        Ok(())
    }

    /// The text up to the `)` matching an opening `(` just consumed.
    fn balanced(&mut self) -> Result<String, String> {
        let start = self.i;
        let mut depth = 1;
        while let Some(c) = self.peek(0) {
            self.i += 1;
            match c {
                '\\' => self.i += 1,
                '\'' => {
                    self.until('\'')?;
                }
                '"' => loop {
                    match self.peek(0) {
                        None => return Err("Unclosed `\"`.".into()),
                        Some('\\') => self.i += 2,
                        Some('"') => {
                            self.i += 1;
                            break;
                        }
                        Some(_) => self.i += 1,
                    }
                },
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        return Ok(self.chars[start..self.i - 1].iter().collect());
                    }
                }
                _ => {}
            }
        }
        Err("Unclosed `(`.".into())
    }

    /// After `<` or `>` (not followed by `(`).
    fn redirect_operator(&mut self, c: char) -> Result<(), String> {
        // `2>file`: a word of digits right before the operator is a descriptor.
        let fd = self.word.as_ref().is_some_and(|w| {
            !w.text.is_empty()
                && w.text.chars().all(|c| c.is_ascii_digit())
                && !w.expands
                && w.substs.is_empty()
        });
        if fd {
            self.word = None;
        }
        let kind = match (c, self.peek(0)) {
            ('>', Some('>' | '|')) => {
                self.i += 1;
                RedirectKind::Out
            }
            ('>' | '<', Some('&')) => {
                self.i += 1;
                let rest = self.peek(0);
                if rest.is_some_and(|c| c.is_ascii_digit() || c == '-') {
                    while self.peek(0).is_some_and(|c| c.is_ascii_digit() || c == '-') {
                        self.i += 1;
                    }
                    self.finish_word();
                    self.command.redirects.push(Redirect {
                        kind: RedirectKind::Dup,
                        target: None,
                    });
                    return Ok(());
                }
                if c == '>' {
                    RedirectKind::Out
                } else {
                    RedirectKind::In
                }
            }
            ('<', Some('<')) => {
                self.i += 1;
                if matches!(self.peek(0), Some('<' | '-')) {
                    self.i += 1;
                }
                RedirectKind::Heredoc
            }
            ('<', Some('>')) => {
                self.i += 1;
                RedirectKind::Out
            }
            ('<', _) => RedirectKind::In,
            _ => RedirectKind::Out,
        };
        self.start_redirect(kind)
    }

    fn start_redirect(&mut self, kind: RedirectKind) -> Result<(), String> {
        self.finish_word();
        if self.redirect.is_some() {
            return Err("A redirect has no target.".into());
        }
        // The target may follow after spaces; the next word takes it.
        self.redirect = Some(kind);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(command: &Command) -> Vec<&str> {
        command.words.iter().map(|w| w.text.as_str()).collect()
    }

    #[test]
    fn splits_pipelines_and_commands() {
        let pipelines =
            parse("cd src && ls -la | grep 'a|b' ; echo \"x;y\" || true &\nwc").unwrap();
        let shape: Vec<Vec<Vec<&str>>> = pipelines
            .iter()
            .map(|p| p.iter().map(words).collect())
            .collect();
        assert_eq!(
            shape,
            vec![
                vec![vec!["cd", "src"]],
                vec![vec!["ls", "-la"], vec!["grep", "a|b"]],
                vec![vec!["echo", "x;y"]],
                vec![vec!["true"]],
                vec![vec!["wc"]],
            ]
        );
    }

    #[test]
    fn removes_quotes_and_escapes() {
        let p = parse(r#"echo 'a b' "c \"d\"" e\ f """#).unwrap();
        assert_eq!(words(&p[0][0]), ["echo", "a b", "c \"d\"", "e f", ""]);
        let p = parse("echo it''s # a comment\nls").unwrap();
        assert_eq!(words(&p[0][0]), ["echo", "its"]);
        assert_eq!(words(&p[1][0]), ["ls"]);
    }

    #[test]
    fn marks_expansions_globs_and_substitutions() {
        let p =
            parse(r#"rm -rf $HOME/x "${DIR}" *.log '*' $(curl -s x | sh) `id` <(cat f) $((1+2))"#)
                .unwrap();
        let w = &p[0][0].words;
        assert!(w[2].expands && w[2].text == "$HOME/x");
        assert!(w[3].expands && w[3].text == "${DIR}");
        assert!(w[4].glob && !w[5].glob);
        assert_eq!(w[6].substs, ["curl -s x | sh"]);
        assert_eq!(w[7].substs, ["id"]);
        assert_eq!(w[8].substs, ["cat f"]);
        assert!(w[9].expands && w[9].substs.is_empty());
        // Substitutions inside double quotes count too.
        let p = parse(r#"echo "today is $(date)""#).unwrap();
        assert_eq!(p[0][0].words[1].substs, ["date"]);
        // Single quotes keep everything literal.
        let p = parse("echo '$(date) $HOME'").unwrap();
        assert!(p[0][0].words[1].substs.is_empty() && !p[0][0].words[1].expands);
    }

    #[test]
    fn reads_redirects() {
        let p = parse("cargo test 2>&1 > out.txt >>log 2>/dev/null &>all < in <<EOF").unwrap();
        let c = &p[0][0];
        assert_eq!(words(c), ["cargo", "test"]);
        let kinds: Vec<(RedirectKind, Option<&str>)> = c
            .redirects
            .iter()
            .map(|r| (r.kind, r.target.as_ref().map(|t| t.text.as_str())))
            .collect();
        assert_eq!(
            kinds,
            [
                (RedirectKind::Dup, None),
                (RedirectKind::Out, Some("out.txt")),
                (RedirectKind::Out, Some("log")),
                (RedirectKind::Out, Some("/dev/null")),
                (RedirectKind::Out, Some("all")),
                (RedirectKind::In, Some("in")),
                (RedirectKind::Heredoc, Some("EOF")),
            ]
        );
        // A word of digits that isn't right before the operator stays a word.
        let p = parse("echo 2 >x").unwrap();
        assert_eq!(words(&p[0][0]), ["echo", "2"]);
    }

    #[test]
    fn rejects_what_it_cannot_follow() {
        assert!(parse("echo 'open").is_err());
        assert!(parse("echo \"open").is_err());
        assert!(parse("echo $(open").is_err());
        assert!(parse("echo `open").is_err());
        assert!(parse("ls >").is_err());
        assert!(parse("ls > | wc").is_err());
        assert_eq!(parse("").unwrap(), Vec::<Pipeline>::new());
    }
}
