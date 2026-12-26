use crate::launcher::index::{ItemKind, ResultSection, SearchResult};

// ============================================================================
// Arithmetic, Percentage & Base Conversion Evaluator
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OutputFormat {
    Auto,
    Hex,
    Bin,
    Oct,
    Dec,
}

fn split_output_format(input: &str) -> (&str, OutputFormat) {
    let lower = input.to_ascii_lowercase();
    for (suffix, fmt) in [
        (" to hex", OutputFormat::Hex),
        (" in hex", OutputFormat::Hex),
        (" в hex", OutputFormat::Hex),
        (" В hex", OutputFormat::Hex),
        (" to bin", OutputFormat::Bin),
        (" in bin", OutputFormat::Bin),
        (" в bin", OutputFormat::Bin),
        (" В bin", OutputFormat::Bin),
        (" to oct", OutputFormat::Oct),
        (" in oct", OutputFormat::Oct),
        (" в oct", OutputFormat::Oct),
        (" В oct", OutputFormat::Oct),
        (" to dec", OutputFormat::Dec),
        (" in dec", OutputFormat::Dec),
        (" в dec", OutputFormat::Dec),
        (" В dec", OutputFormat::Dec),
    ] {
        if lower.ends_with(suffix) {
            let cut = input.len() - suffix.len();
            return (input[..cut].trim(), fmt);
        }
    }
    (input, OutputFormat::Auto)
}

pub(super) fn try_eval_expression(input: &str, explicit: bool) -> Option<Vec<SearchResult>> {
    let (expr_str, out_fmt) = split_output_format(input);
    if expr_str.is_empty() {
        return None;
    }

    // Handle natural phrasing: `15% of 200` / `15% от 200`
    let normalized = rewrite_percent_of(expr_str);
    let tokens = tokenize(&normalized)?;
    if tokens.is_empty() {
        return None;
    }

    // Guard against false positives in implicit (non-`=`) mode:
    // Require either an explicit base conversion, a hex/bin/oct literal, an operator,
    // a percent sign, or a function call (so plain numbers like `2024` or filenames don't trigger).
    let has_radix_literal = tokens.iter().any(|t| matches!(t, Token::RadixInt(_)));
    let has_operator_or_fn = tokens.iter().any(|t| {
        matches!(
            t,
            Token::Plus
                | Token::Minus
                | Token::Star
                | Token::Slash
                | Token::Caret
                | Token::Percent
                | Token::Ident(_)
        )
    });

    if !explicit && out_fmt == OutputFormat::Auto && !has_radix_literal && !has_operator_or_fn {
        return None;
    }
    // Single bare identifier (like "pi" or "e") shouldn't hijack normal search without `=`.
    if !explicit && tokens.len() == 1 && matches!(tokens[0], Token::Ident(_)) {
        return None;
    }

    let mut parser = Parser {
        tokens: &tokens,
        pos: 0,
        depth: 0,
    };
    let val = parser.parse_expr()?;
    if parser.pos != tokens.len() || !val.is_finite() {
        return None;
    }

    let int_val = to_exact_u64(val);
    let dec_str = format_number(val);

    let primary = match out_fmt {
        OutputFormat::Hex => int_val.map(|n| format!("0x{:X}", n)).unwrap_or_else(|| dec_str.clone()),
        OutputFormat::Bin => int_val.map(|n| format!("0b{:b}", n)).unwrap_or_else(|| dec_str.clone()),
        OutputFormat::Oct => int_val.map(|n| format!("0o{:o}", n)).unwrap_or_else(|| dec_str.clone()),
        OutputFormat::Dec | OutputFormat::Auto => dec_str.clone(),
    };

    let subtitle = if let Some(n) = int_val {
        let show_bases = has_radix_literal || out_fmt != OutputFormat::Auto || explicit;
        if show_bases && n <= 0xFFFF_FFFF_FFFF {
            let hex_repr = format!("0x{:X}", n);
            let bin_part = if n <= 0xFFFF {
                format!("  ·  0b{:b}", n)
            } else {
                String::new()
            };
            if out_fmt == OutputFormat::Hex {
                format!("{}  ·  DEC {}{}", expr_str, n, bin_part)
            } else if out_fmt == OutputFormat::Bin {
                format!("{}  ·  DEC {}  ·  {}", expr_str, n, hex_repr)
            } else if expr_str.eq_ignore_ascii_case(&hex_repr) {
                format!("HEX {}{}", hex_repr, bin_part)
            } else if expr_str.starts_with("0b") || expr_str.starts_with("0B") {
                format!("BIN {}  ·  {}", expr_str, hex_repr)
            } else {
                format!("{}  ·  {}{}", expr_str, hex_repr, bin_part)
            }
        } else {
            format!("{}  =  {}", expr_str, primary)
        }
    } else {
        format!("{}  =  {}", expr_str, primary)
    };

    Some(vec![SearchResult {
        path_key: "calc::0".into(),
        path_orig: primary.clone(),
        name_orig: primary,
        subtitle,
        kind: ItemKind::Calculator,
        section: ResultSection::None,
        match_positions: Vec::new(),
        score: 10_000,
        color_swatch: None,
        window_hwnd: 0,
    }])
}

fn rewrite_percent_of(input: &str) -> String {
    let lower = input.to_lowercase();
    for sep in ["% of ", "% от "] {
        if let Some(idx) = lower.find(sep) {
            let left = lower[..idx].trim();
            let right = lower[idx + sep.len()..].trim();
            if !left.is_empty() && !right.is_empty() {
                return format!("(({}) / 100) * ({})", left, right);
            }
        }
    }
    input.to_string()
}

fn to_exact_u64(val: f64) -> Option<u64> {
    if val >= 0.0 && val <= (1u64 << 53) as f64 && (val - val.round()).abs() < 1e-9 {
        Some(val.round() as u64)
    } else {
        None
    }
}

pub fn format_number(val: f64) -> String {
    if val.abs() < 1e-12 {
        return "0".into();
    }
    if val.abs() < 1e15 && (val - val.round()).abs() < 1e-9 {
        return format!("{}", val.round() as i64);
    }
    // Round to 10 decimal places and trim trailing zeros to eliminate IEEE-754 noise (e.g. 0.1+0.2).
    let s = format!("{:.10}", val);
    let trimmed = s.trim_end_matches('0').trim_end_matches('.');
    if trimmed == "-0" {
        "0".into()
    } else {
        trimmed.to_string()
    }
}

// ============================================================================
// Tokenizer & Recursive-Descent Parser
// ============================================================================

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Number(f64),
    RadixInt(u64),
    Ident(String),
    Plus,
    Minus,
    Star,
    Slash,
    Caret,
    Percent,
    LParen,
    RParen,
    Comma,
}

fn tokenize(input: &str) -> Option<Vec<Token>> {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut out = Vec::with_capacity(16);

    while i < len {
        let ch = bytes[i];
        if ch.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        match ch {
            b'+' => {
                out.push(Token::Plus);
                i += 1;
            }
            b'-' => {
                out.push(Token::Minus);
                i += 1;
            }
            b'*' => {
                if i + 1 < len && bytes[i + 1] == b'*' {
                    out.push(Token::Caret);
                    i += 2;
                } else {
                    out.push(Token::Star);
                    i += 1;
                }
            }
            b'/' => {
                out.push(Token::Slash);
                i += 1;
            }
            b'^' => {
                out.push(Token::Caret);
                i += 1;
            }
            b'%' => {
                out.push(Token::Percent);
                i += 1;
            }
            b'(' => {
                out.push(Token::LParen);
                i += 1;
            }
            b')' => {
                out.push(Token::RParen);
                i += 1;
            }
            b',' => {
                out.push(Token::Comma);
                i += 1;
            }
            b'0'..=b'9' | b'.' => {
                // Check radix prefix: 0x / 0b / 0o
                if ch == b'0' && i + 2 <= len {
                    if let Some(&prefix) = bytes.get(i + 1) {
                        let radix = match prefix {
                            b'x' | b'X' => Some(16),
                            b'b' | b'B' => Some(2),
                            b'o' | b'O' => Some(8),
                            _ => None,
                        };
                        if let Some(r) = radix {
                            let start = i + 2;
                            let mut end = start;
                            while end < len
                                && (bytes[end] == b'_'
                                    || (bytes[end] as char).is_digit(r))
                            {
                                end += 1;
                            }
                            if end == start {
                                return None;
                            }
                            let cleaned: String = input[start..end]
                                .chars()
                                .filter(|&c| c != '_')
                                .collect();
                            let val = u64::from_str_radix(&cleaned, r).ok()?;
                            out.push(Token::RadixInt(val));
                            i = end;
                            continue;
                        }
                    }
                }

                let start = i;
                let mut seen_dot = ch == b'.';
                i += 1;
                while i < len {
                    let c = bytes[i];
                    if c.is_ascii_digit() || c == b'_' {
                        i += 1;
                    } else if c == b'.' && !seen_dot {
                        seen_dot = true;
                        i += 1;
                    } else {
                        break;
                    }
                }
                let raw = &input[start..i];
                if raw == "." {
                    return None;
                }
                let cleaned: String = raw.chars().filter(|&c| c != '_').collect();
                let val: f64 = cleaned.parse().ok()?;
                out.push(Token::Number(val));
            }
            b'a'..=b'z' | b'A'..=b'Z' => {
                let start = i;
                while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                let ident = input[start..i].to_ascii_lowercase();
                // Allow Unicode/ASCII `x` as multiplication only if surrounded by numbers? Keep strict to avoid false positives.
                out.push(Token::Ident(ident));
            }
            _ => {
                // Support Unicode math symbols: × (U+00D7), ÷ (U+00F7), − (U+2212)
                let rest = &input[i..];
                let first = rest.chars().next()?;
                match first {
                    '×' => out.push(Token::Star),
                    '÷' => out.push(Token::Slash),
                    '−' => out.push(Token::Minus),
                    _ => return None,
                }
                i += first.len_utf8();
            }
        }
    }

    Some(out)
}

const MAX_CALC_DEPTH: usize = 32;

struct Parser<'a> {
    tokens: &'a [Token],
    pos: usize,
    depth: usize,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Option<&Token> {
        let tok = self.tokens.get(self.pos)?;
        self.pos += 1;
        Some(tok)
    }

    // expr := term ( ('+' | '-') term_with_pct )*
    fn parse_expr(&mut self) -> Option<f64> {
        let mut lhs = self.parse_term()?;
        while let Some(op) = self.peek().cloned() {
            match op {
                Token::Plus | Token::Minus => {
                    self.next();
                    let (rhs, is_pct) = self.parse_term_maybe_pct()?;
                    let delta = if is_pct { lhs * (rhs / 100.0) } else { rhs };
                    lhs = if matches!(op, Token::Plus) {
                        lhs + delta
                    } else {
                        lhs - delta
                    };
                }
                _ => break,
            }
        }
        Some(lhs)
    }

    // Parses a term and reports whether it was a bare percentage (`15%`) for `A + B%` / `A - B%`.
    fn parse_term_maybe_pct(&mut self) -> Option<(f64, bool)> {
        let mut lhs = self.parse_power()?;
        if matches!(self.peek(), Some(Token::Percent)) {
            // Look ahead: if followed by `*` or `/`, treat `%` as `/100` factor inside term.
            let next_after = self.tokens.get(self.pos + 1);
            if !matches!(next_after, Some(Token::Star | Token::Slash)) {
                self.next();
                return Some((lhs, true));
            }
            self.next();
            lhs /= 100.0;
        }
        while let Some(op) = self.peek().cloned() {
            match op {
                Token::Star => {
                    self.next();
                    let rhs = self.parse_factor_with_pct()?;
                    lhs *= rhs;
                }
                Token::Slash => {
                    self.next();
                    let rhs = self.parse_factor_with_pct()?;
                    if rhs.abs() < 1e-15 {
                        return None;
                    }
                    lhs /= rhs;
                }
                _ => break,
            }
        }
        Some((lhs, false))
    }

    fn parse_term(&mut self) -> Option<f64> {
        let mut lhs = self.parse_factor_with_pct()?;
        while let Some(op) = self.peek().cloned() {
            match op {
                Token::Star => {
                    self.next();
                    let rhs = self.parse_factor_with_pct()?;
                    lhs *= rhs;
                }
                Token::Slash => {
                    self.next();
                    let rhs = self.parse_factor_with_pct()?;
                    if rhs.abs() < 1e-15 {
                        return None;
                    }
                    lhs /= rhs;
                }
                _ => break,
            }
        }
        Some(lhs)
    }

    fn parse_factor_with_pct(&mut self) -> Option<f64> {
        let mut val = self.parse_power()?;
        while matches!(self.peek(), Some(Token::Percent)) {
            self.next();
            val /= 100.0;
        }
        Some(val)
    }

    // Right-associative power: unary ('^' power)?
    fn parse_power(&mut self) -> Option<f64> {
        if self.depth >= MAX_CALC_DEPTH {
            return None;
        }
        self.depth += 1;
        let res = (|| {
            let base = self.parse_unary()?;
            if matches!(self.peek(), Some(Token::Caret)) {
                self.next();
                let exp = self.parse_power()?;
                let r = base.powf(exp);
                if !r.is_finite() {
                    return None;
                }
                return Some(r);
            }
            Some(base)
        })();
        self.depth -= 1;
        res
    }

    fn parse_unary(&mut self) -> Option<f64> {
        if self.depth >= MAX_CALC_DEPTH {
            return None;
        }
        self.depth += 1;
        let res = (|| match self.peek() {
            Some(Token::Plus) => {
                self.next();
                self.parse_unary()
            }
            Some(Token::Minus) => {
                self.next();
                Some(-self.parse_unary()?)
            }
            _ => self.parse_primary(),
        })();
        self.depth -= 1;
        res
    }

    fn parse_primary(&mut self) -> Option<f64> {
        if self.depth >= MAX_CALC_DEPTH {
            return None;
        }
        self.depth += 1;
        let res = (|| match self.next()?.clone() {
            Token::Number(n) => Some(n),
            Token::RadixInt(n) => Some(n as f64),
            Token::LParen => {
                let v = self.parse_expr()?;
                if !matches!(self.next(), Some(Token::RParen)) {
                    None
                } else {
                    Some(v)
                }
            }
            Token::Ident(name) => {
                if matches!(self.peek(), Some(Token::LParen)) {
                    self.next(); // consume '('
                    let mut args = Vec::with_capacity(2);
                    if !matches!(self.peek(), Some(Token::RParen)) {
                        args.push(self.parse_expr()?);
                        while matches!(self.peek(), Some(Token::Comma)) {
                            self.next();
                            args.push(self.parse_expr()?);
                        }
                    }
                    if !matches!(self.next(), Some(Token::RParen)) {
                        None
                    } else {
                        eval_function(&name, &args)
                    }
                } else {
                    match name.as_str() {
                        "pi" => Some(std::f64::consts::PI),
                        "e" => Some(std::f64::consts::E),
                        _ => None,
                    }
                }
            }
            _ => None,
        })();
        self.depth -= 1;
        res
    }
}

fn eval_function(name: &str, args: &[f64]) -> Option<f64> {
    match (name, args.len()) {
        ("sqrt", 1) if args[0] >= 0.0 => Some(args[0].sqrt()),
        ("abs", 1) => Some(args[0].abs()),
        ("floor", 1) => Some(args[0].floor()),
        ("ceil", 1) => Some(args[0].ceil()),
        ("round", 1) => Some(args[0].round()),
        ("sin", 1) => Some(args[0].sin()),
        ("cos", 1) => Some(args[0].cos()),
        ("tan", 1) => Some(args[0].tan()),
        ("ln", 1) if args[0] > 0.0 => Some(args[0].ln()),
        ("log", 1) | ("log10", 1) if args[0] > 0.0 => Some(args[0].log10()),
        ("log2", 1) if args[0] > 0.0 => Some(args[0].log2()),
        ("min", 2) => Some(args[0].min(args[1])),
        ("max", 2) => Some(args[0].max(args[1])),
        ("pow", 2) => Some(args[0].powf(args[1])),
        _ => None,
    }
}
