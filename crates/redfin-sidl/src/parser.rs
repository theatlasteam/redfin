//! Lexer and recursive-descent parser for `.sidl` files.

use crate::SidlError;
use crate::ast::{EventDef, FieldDef, MethodDef, ServiceDef, StructDef, TypeRef};

#[derive(Debug, Clone, PartialEq, Eq)]
enum TokenKind {
    Ident(String),
    Str(String),
    LBrace,
    RBrace,
    LParen,
    RParen,
    LAngle,
    RAngle,
    Colon,
    Comma,
    Arrow,
    Eof,
}

#[derive(Debug, Clone)]
struct Token {
    kind: TokenKind,
    line: usize,
    col: usize,
}

struct Lexer<'a> {
    bytes: &'a [u8],
    pos: usize,
    line: usize,
    col: usize,
}

impl<'a> Lexer<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            bytes: input.as_bytes(),
            pos: 0,
            line: 1,
            col: 1,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn peek_next(&self) -> Option<u8> {
        self.bytes.get(self.pos + 1).copied()
    }

    fn bump(&mut self) -> Option<u8> {
        let b = self.bytes.get(self.pos).copied()?;
        self.pos += 1;
        if b == b'\n' {
            self.line += 1;
            self.col = 1;
        } else {
            self.col += 1;
        }
        Some(b)
    }

    fn skip_ws_and_comments(&mut self) {
        loop {
            match self.peek() {
                Some(b' ' | b'\t' | b'\r' | b'\n') => {
                    self.bump();
                }
                Some(b'#') => {
                    while let Some(b) = self.bump() {
                        if b == b'\n' {
                            break;
                        }
                    }
                }
                Some(b'/') if self.peek_next() == Some(b'/') => {
                    while let Some(b) = self.bump() {
                        if b == b'\n' {
                            break;
                        }
                    }
                }
                _ => break,
            }
        }
    }

    fn tokenize(mut self) -> Result<Vec<Token>, SidlError> {
        let mut tokens = Vec::new();
        loop {
            self.skip_ws_and_comments();
            let line = self.line;
            let col = self.col;
            let Some(b) = self.peek() else {
                tokens.push(Token {
                    kind: TokenKind::Eof,
                    line,
                    col,
                });
                return Ok(tokens);
            };

            let kind = match b {
                b'{' => {
                    self.bump();
                    TokenKind::LBrace
                }
                b'}' => {
                    self.bump();
                    TokenKind::RBrace
                }
                b'(' => {
                    self.bump();
                    TokenKind::LParen
                }
                b')' => {
                    self.bump();
                    TokenKind::RParen
                }
                b'<' => {
                    self.bump();
                    TokenKind::LAngle
                }
                b'>' => {
                    self.bump();
                    TokenKind::RAngle
                }
                b':' => {
                    self.bump();
                    TokenKind::Colon
                }
                b',' => {
                    self.bump();
                    TokenKind::Comma
                }
                b'-' if self.peek_next() == Some(b'>') => {
                    self.bump();
                    self.bump();
                    TokenKind::Arrow
                }
                b'"' => {
                    self.bump();
                    let mut s = String::new();
                    let mut closed = false;
                    while let Some(ch) = self.bump() {
                        if ch == b'"' {
                            closed = true;
                            break;
                        }
                        if ch == b'\\' {
                            let esc = self.bump().ok_or_else(|| SidlError::Parse {
                                line: self.line,
                                col: self.col,
                                message: "unterminated escape sequence in string".into(),
                            })?;
                            match esc {
                                b'"' => s.push('"'),
                                b'\\' => s.push('\\'),
                                b'n' => s.push('\n'),
                                b't' => s.push('\t'),
                                other => {
                                    return Err(SidlError::Parse {
                                        line: self.line,
                                        col: self.col,
                                        message: format!(
                                            "unsupported escape '\\{}'",
                                            other as char
                                        ),
                                    });
                                }
                            }
                        } else if ch.is_ascii() {
                            s.push(ch as char);
                        } else {
                            return Err(SidlError::Parse {
                                line: self.line,
                                col: self.col,
                                message: "non-ASCII byte in string literal".into(),
                            });
                        }
                    }
                    if !closed {
                        return Err(SidlError::Parse {
                            line,
                            col,
                            message: "unterminated string literal".into(),
                        });
                    }
                    TokenKind::Str(s)
                }
                c if c.is_ascii_alphabetic() || c == b'_' => {
                    let start = self.pos;
                    while let Some(nc) = self.peek() {
                        if nc.is_ascii_alphanumeric() || nc == b'_' {
                            self.bump();
                        } else {
                            break;
                        }
                    }
                    let ident = std::str::from_utf8(&self.bytes[start..self.pos])
                        .map_err(|_| SidlError::Parse {
                            line,
                            col,
                            message: "invalid UTF-8 in identifier".into(),
                        })?
                        .to_string();
                    TokenKind::Ident(ident)
                }
                other => {
                    return Err(SidlError::Parse {
                        line,
                        col,
                        message: format!("unexpected character '{}'", other as char),
                    });
                }
            };
            tokens.push(Token { kind, line, col });
        }
    }
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
}

impl Parser {
    fn new(tokens: Vec<Token>) -> Self {
        Self { tokens, pos: 0 }
    }

    fn current(&self) -> &Token {
        &self.tokens[self.pos.min(self.tokens.len() - 1)]
    }

    fn advance(&mut self) -> Token {
        let tok = self.current().clone();
        if self.pos < self.tokens.len() - 1 {
            self.pos += 1;
        }
        tok
    }

    fn err(&self, message: impl Into<String>) -> SidlError {
        let tok = self.current();
        SidlError::Parse {
            line: tok.line,
            col: tok.col,
            message: message.into(),
        }
    }

    fn expect_keyword(&mut self, kw: &str) -> Result<(), SidlError> {
        match &self.current().kind {
            TokenKind::Ident(s) if s == kw => {
                self.advance();
                Ok(())
            }
            other => Err(self.err(format!("expected keyword '{kw}', found {other:?}"))),
        }
    }

    fn expect_ident(&mut self, context: &str) -> Result<String, SidlError> {
        match self.current().kind.clone() {
            TokenKind::Ident(s) => {
                self.advance();
                Ok(s)
            }
            other => Err(self.err(format!("expected {context}, found {other:?}"))),
        }
    }

    fn expect_string(&mut self, context: &str) -> Result<String, SidlError> {
        match self.current().kind.clone() {
            TokenKind::Str(s) => {
                self.advance();
                Ok(s)
            }
            other => Err(self.err(format!("expected {context} string, found {other:?}"))),
        }
    }

    fn expect_token(&mut self, expected: TokenKind) -> Result<(), SidlError> {
        if self.current().kind == expected {
            self.advance();
            Ok(())
        } else {
            Err(self.err(format!(
                "expected {expected:?}, found {:?}",
                self.current().kind
            )))
        }
    }

    fn parse_service(&mut self) -> Result<ServiceDef, SidlError> {
        self.expect_keyword("service")?;
        let name = self.expect_ident("service name")?;
        let interface_id = self.expect_string("interface id")?;
        self.expect_keyword("capability")?;
        let capability = self.expect_string("service capability")?;
        self.expect_token(TokenKind::LBrace)?;

        let mut structs = Vec::new();
        let mut methods = Vec::new();
        let mut events = Vec::new();

        while self.current().kind != TokenKind::RBrace {
            if self.current().kind == TokenKind::Eof {
                return Err(self.err("unexpected EOF inside service block"));
            }
            match &self.current().kind {
                TokenKind::Ident(kw) if kw == "struct" => {
                    structs.push(self.parse_struct()?);
                }
                TokenKind::Ident(kw) if kw == "method" => {
                    methods.push(self.parse_method()?);
                }
                TokenKind::Ident(kw) if kw == "event" => {
                    events.push(self.parse_event()?);
                }
                other => {
                    return Err(self.err(format!(
                        "expected 'struct', 'method', or 'event', found {other:?}"
                    )));
                }
            }
        }
        self.expect_token(TokenKind::RBrace)?;
        self.expect_token(TokenKind::Eof)?;

        Ok(ServiceDef {
            name,
            interface_id,
            capability,
            structs,
            methods,
            events,
        })
    }

    fn parse_struct(&mut self) -> Result<StructDef, SidlError> {
        self.expect_keyword("struct")?;
        let name = self.expect_ident("struct name")?;
        self.expect_token(TokenKind::LBrace)?;
        let mut fields = Vec::new();
        while self.current().kind != TokenKind::RBrace {
            if self.current().kind == TokenKind::Eof {
                return Err(self.err("unexpected EOF inside struct definition"));
            }
            let field_name = self.expect_ident("field name")?;
            self.expect_token(TokenKind::Colon)?;
            let ty = self.parse_type()?;
            fields.push(FieldDef {
                name: field_name,
                ty,
            });
            if self.current().kind == TokenKind::Comma {
                self.advance();
            }
        }
        self.expect_token(TokenKind::RBrace)?;
        Ok(StructDef { name, fields })
    }

    fn parse_param_list(&mut self) -> Result<Vec<FieldDef>, SidlError> {
        self.expect_token(TokenKind::LParen)?;
        let mut params = Vec::new();
        while self.current().kind != TokenKind::RParen {
            if self.current().kind == TokenKind::Eof {
                return Err(self.err("unexpected EOF inside parameter list"));
            }
            let name = self.expect_ident("parameter name")?;
            self.expect_token(TokenKind::Colon)?;
            let ty = self.parse_type()?;
            params.push(FieldDef { name, ty });
            if self.current().kind == TokenKind::Comma {
                self.advance();
            } else if self.current().kind != TokenKind::RParen {
                return Err(self.err("expected ',' or ')' in parameter list"));
            }
        }
        self.expect_token(TokenKind::RParen)?;
        Ok(params)
    }

    fn parse_method(&mut self) -> Result<MethodDef, SidlError> {
        self.expect_keyword("method")?;
        let name = self.expect_ident("method name")?;
        let params = self.parse_param_list()?;
        self.expect_token(TokenKind::Arrow)?;
        let return_type = self.parse_type()?;
        let capability = match &self.current().kind {
            TokenKind::Ident(kw) if kw == "capability" => {
                self.advance();
                Some(self.expect_string("method capability")?)
            }
            _ => None,
        };
        Ok(MethodDef {
            name,
            params,
            return_type,
            capability,
        })
    }

    fn parse_event(&mut self) -> Result<EventDef, SidlError> {
        self.expect_keyword("event")?;
        let name = self.expect_ident("event name")?;
        let params = self.parse_param_list()?;
        Ok(EventDef { name, params })
    }

    fn parse_type(&mut self) -> Result<TypeRef, SidlError> {
        if self.current().kind == TokenKind::LParen {
            self.advance();
            self.expect_token(TokenKind::RParen)?;
            return Ok(TypeRef::Unit);
        }
        let name = self.expect_ident("type name")?;
        match name.as_str() {
            "bool" => Ok(TypeRef::Bool),
            "u32" => Ok(TypeRef::U32),
            "i32" => Ok(TypeRef::I32),
            "u64" => Ok(TypeRef::U64),
            "i64" => Ok(TypeRef::I64),
            "f64" => Ok(TypeRef::F64),
            "String" => Ok(TypeRef::String),
            "Value" => Ok(TypeRef::Value),
            "unit" => Ok(TypeRef::Unit),
            "Vec" => {
                self.expect_token(TokenKind::LAngle)?;
                let inner = self.parse_type()?;
                self.expect_token(TokenKind::RAngle)?;
                Ok(TypeRef::Vec(Box::new(inner)))
            }
            "Option" => {
                self.expect_token(TokenKind::LAngle)?;
                let inner = self.parse_type()?;
                self.expect_token(TokenKind::RAngle)?;
                Ok(TypeRef::Option(Box::new(inner)))
            }
            other => Ok(TypeRef::Named(other.to_string())),
        }
    }
}

/// Parse a `.sidl` source string into a `ServiceDef` AST without running semantic validation.
pub fn parse_service(input: &str) -> Result<ServiceDef, SidlError> {
    let tokens = Lexer::new(input).tokenize()?;
    Parser::new(tokens).parse_service()
}
