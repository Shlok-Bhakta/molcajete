//! Valve's text format, which Steam keeps its lists and manifests in.

/// One block of Valve's text format (`.vdf` and `.acf` files): `"key" "value"`
/// pairs and `"key" { ... }` blocks, in the order the file has them.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Vdf(Vec<(String, Value)>);

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Text(String),
    Block(Vdf),
}

impl Vdf {
    /// Reads as much as makes sense. A file Steam is halfway through writing
    /// just comes out shorter.
    pub fn parse(text: &str) -> Vdf {
        block(&mut Tokens(text.chars().peekable()), 0)
    }

    /// The first entry called `key`. Case is ignored: Steam writes "apps" in
    /// one place and "Apps" in another.
    fn get(&self, key: &str) -> Option<&Value> {
        self.0.iter().find(|(name, _)| name.eq_ignore_ascii_case(key)).map(|(_, value)| value)
    }

    pub fn text(&self, key: &str) -> Option<&str> {
        match self.get(key)? {
            Value::Text(text) => Some(text),
            Value::Block(_) => None,
        }
    }

    /// A number, or 0 when it is missing or not a number.
    pub fn number(&self, key: &str) -> u64 {
        self.text(key).and_then(|text| text.trim().parse().ok()).unwrap_or(0)
    }

    pub fn block(&self, key: &str) -> Option<&Vdf> {
        match self.get(key)? {
            Value::Block(block) => Some(block),
            Value::Text(_) => None,
        }
    }

    /// Follows `keys` down through nested blocks.
    pub fn at(&self, keys: &[&str]) -> Option<&Vdf> {
        keys.iter().try_fold(self, |block, key| block.block(key))
    }

    /// Every block inside this one, with its name.
    pub fn blocks(&self) -> impl Iterator<Item = (&str, &Vdf)> {
        self.0.iter().filter_map(|(name, value)| match value {
            Value::Block(block) => Some((name.as_str(), block)),
            Value::Text(_) => None,
        })
    }
}

enum Token {
    Text(String),
    Open,
    Close,
}

struct Tokens<'a>(std::iter::Peekable<std::str::Chars<'a>>);

impl Iterator for Tokens<'_> {
    type Item = Token;

    fn next(&mut self) -> Option<Token> {
        loop {
            match self.0.next()? {
                c if c.is_whitespace() => {}
                '{' => return Some(Token::Open),
                '}' => return Some(Token::Close),
                // A comment runs to the end of the line.
                '/' if self.0.peek() == Some(&'/') => {
                    for c in self.0.by_ref() {
                        if c == '\n' {
                            break;
                        }
                    }
                }
                '"' => {
                    let mut text = String::new();
                    while let Some(c) = self.0.next() {
                        match c {
                            '"' => break,
                            '\\' => match self.0.next() {
                                Some('n') => text.push('\n'),
                                Some('t') => text.push('\t'),
                                Some(other) => text.push(other),
                                None => break,
                            },
                            c => text.push(c),
                        }
                    }
                    return Some(Token::Text(text));
                }
                first => {
                    let mut text = first.to_string();
                    while let Some(&c) = self.0.peek() {
                        if c.is_whitespace() || c == '{' || c == '}' || c == '"' {
                            break;
                        }
                        text.push(c);
                        self.0.next();
                    }
                    // `[$WIN32]` and the like say which systems an entry is
                    // for; they are not keys or values.
                    if !(text.starts_with('[') && text.ends_with(']')) {
                        return Some(Token::Text(text));
                    }
                }
            }
        }
    }
}

/// The deepest nesting read: Steam's own files go five or six deep. Deeper
/// blocks are skipped, so a damaged file cannot run the stack out.
const MAX_DEPTH: usize = 32;

fn block(tokens: &mut Tokens, depth: usize) -> Vdf {
    let mut entries = Vec::new();
    while let Some(token) = tokens.next() {
        let Token::Text(key) = token else {
            // A closing brace ends this block; a stray opening one is skipped
            // with everything inside it.
            if matches!(token, Token::Open) {
                skip(tokens);
                continue;
            }
            break;
        };
        match tokens.next() {
            Some(Token::Text(value)) => entries.push((key, Value::Text(value))),
            Some(Token::Open) if depth < MAX_DEPTH => entries.push((key, Value::Block(block(tokens, depth + 1)))),
            Some(Token::Open) => skip(tokens),
            Some(Token::Close) | None => break,
        }
    }
    Vdf(entries)
}

/// Skips a block whose opening brace has been read, with everything inside
/// it, without going deeper for each brace.
fn skip(tokens: &mut Tokens) {
    let mut open = 1usize;
    for token in tokens {
        match token {
            Token::Open => open += 1,
            Token::Close => {
                open -= 1;
                if open == 0 {
                    return;
                }
            }
            Token::Text(_) => {}
        }
    }
}
