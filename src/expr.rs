//! Выражения для именованных параметров детали.
//!
//! Грамматика (рекурсивный спуск, только `std`):
//!
//! ```text
//! expr    := term (('+'|'-') term)*
//! term    := unary (('*'|'/') unary)*
//! unary   := ('-'|'+') unary | power
//! power   := primary ('^' unary)?          // ^ правоассоциативен
//! primary := number | ident | '(' expr ')' | func '(' args ')'
//! ```
//!
//! Поддерживаются числа (`40`, `2.5`, `1e-3`), параметры (имена из
//! `parameters`), константа `pi`, функции `sqrt`, `abs`, `min`, `max`,
//! `floor`, `ceil`, `round`, `sin`, `cos`, `tan`, `atan2`. Тригонометрия —
//! в градусах, как во всех CAD.
//!
//! Коды ошибок: `E030` неизвестный параметр, `E031` цикл параметров, `E032`
//! арифметическая ошибка (деление на ноль, `sqrt` от отрицательного,
//! неконечный результат), `E033` зарезервированное имя, `E034` недопустимое
//! имя параметра, `E035` пустое выражение, `E036` синтаксическая ошибка,
//! `E037` превышен предел числа параметров или длины цепочки зависимостей.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

/// Код: неизвестный параметр в выражении.
pub const E_UNKNOWN_PARAM: &str = "E030";
/// Код: цикл зависимостей параметров.
pub const E_CYCLE: &str = "E031";
/// Код: арифметическая ошибка (деление на ноль, `sqrt(-1)`, `NaN`/`∞`).
pub const E_ARITHMETIC: &str = "E032";
/// Код: зарезервированное имя параметра (`pi`, имена функций).
pub const E_RESERVED: &str = "E033";
/// Код: недопустимое имя параметра.
pub const E_INVALID_NAME: &str = "E034";
/// Код: пустое выражение.
pub const E_EMPTY: &str = "E035";
/// Код: синтаксическая ошибка выражения.
pub const E_SYNTAX: &str = "E036";
/// Код: превышен предел числа параметров или длины цепочки зависимостей.
pub const E_PARAM_LIMIT: &str = "E037";

/// Максимальная длина выражения, символов.
pub const MAX_EXPRESSION_LEN: usize = 512;
/// Максимальная глубина вложенности выражения.
pub const MAX_EXPRESSION_DEPTH: usize = 32;
/// Максимальная длина имени параметра, символов.
pub const MAX_PARAM_NAME_LEN: usize = 64;
/// Максимальное число параметров в таблице (защита от перегрузки/огромных входов).
pub const MAX_PARAMETERS: usize = 10_000;
/// Максимальная глубина цепочки зависимостей параметров (защита стека/времени).
pub const MAX_PARAMETER_DEPTH: usize = 256;

/// Имена функций, зарезервированные под вызовы.
pub const FUNCTION_NAMES: [&str; 11] = [
    "sqrt", "abs", "min", "max", "floor", "ceil", "round", "sin", "cos", "tan", "atan2",
];

/// Значение параметра модели: число или строка-выражение.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ParamValue {
    /// Числовой литерал.
    Number(f64),
    /// Строка-выражение (например, `"width/4"`).
    Text(String),
}

impl ParamValue {
    /// Числовое значение литерала, если это число.
    pub fn as_number(&self) -> Option<f64> {
        match self {
            ParamValue::Number(value) => Some(*value),
            ParamValue::Text(_) => None,
        }
    }

    /// Текст выражения, если это строка.
    pub fn as_expression(&self) -> Option<&str> {
        match self {
            ParamValue::Text(text) => Some(text),
            ParamValue::Number(_) => None,
        }
    }
}

impl fmt::Display for ParamValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ParamValue::Number(value) => write!(f, "{value}"),
            ParamValue::Text(text) => write!(f, "{text}"),
        }
    }
}

/// Ошибка разбора, вычисления или разрешения выражения.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExprError {
    /// Машиночитаемый код `E03x`.
    pub code: &'static str,
    /// Русское сообщение с позицией (где применимо).
    pub message: String,
}

impl ExprError {
    /// Ошибка с кодом и сообщением.
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl fmt::Display for ExprError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for ExprError {}

/// Проверяет имя параметра: ASCII `[A-Za-z_][A-Za-z0-9_]*`, до 64 символов,
/// не `pi` и не имя функции.
pub fn validate_name(name: &str) -> Result<(), ExprError> {
    if name.is_empty() {
        return Err(ExprError::new(
            E_INVALID_NAME,
            "недопустимое имя параметра «»: имя не может быть пустым",
        ));
    }
    if name.chars().count() > MAX_PARAM_NAME_LEN {
        return Err(ExprError::new(
            E_INVALID_NAME,
            format!("недопустимое имя параметра «{name}»: длиннее {MAX_PARAM_NAME_LEN} символов"),
        ));
    }
    let mut chars = name.chars();
    let first = chars.next().unwrap_or('\0');
    let valid_start = first.is_ascii_alphabetic() || first == '_';
    let valid_rest = chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_');
    if !valid_start || !valid_rest {
        return Err(ExprError::new(
            E_INVALID_NAME,
            format!("недопустимое имя параметра «{name}»: ожидается [A-Za-z_][A-Za-z0-9_]*"),
        ));
    }
    if name == "pi" || FUNCTION_NAMES.contains(&name) {
        return Err(ExprError::new(
            E_RESERVED,
            format!("имя «{name}» зарезервировано"),
        ));
    }
    Ok(())
}

// ==================== Лексер ====================

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Number(f64, usize),
    Ident(String, usize),
    Plus(usize),
    Minus(usize),
    Star(usize),
    Slash(usize),
    Caret(usize),
    LParen(usize),
    RParen(usize),
    Comma(usize),
    Eof(usize),
}

impl Token {
    fn pos(&self) -> usize {
        match self {
            Token::Number(_, pos)
            | Token::Ident(_, pos)
            | Token::Plus(pos)
            | Token::Minus(pos)
            | Token::Star(pos)
            | Token::Slash(pos)
            | Token::Caret(pos)
            | Token::LParen(pos)
            | Token::RParen(pos)
            | Token::Comma(pos)
            | Token::Eof(pos) => *pos,
        }
    }
}

fn syntax(message: impl Into<String>, pos: usize) -> ExprError {
    ExprError::new(E_SYNTAX, format!("{} (колонка {pos})", message.into()))
}

fn tokenize(input: &str) -> Result<Vec<Token>, ExprError> {
    let chars: Vec<char> = input.chars().collect();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if ch.is_whitespace() {
            i += 1;
            continue;
        }
        let pos = i + 1;
        match ch {
            '+' => {
                tokens.push(Token::Plus(pos));
                i += 1;
            }
            '-' => {
                tokens.push(Token::Minus(pos));
                i += 1;
            }
            '*' => {
                tokens.push(Token::Star(pos));
                i += 1;
            }
            '/' => {
                tokens.push(Token::Slash(pos));
                i += 1;
            }
            '^' => {
                tokens.push(Token::Caret(pos));
                i += 1;
            }
            '(' => {
                tokens.push(Token::LParen(pos));
                i += 1;
            }
            ')' => {
                tokens.push(Token::RParen(pos));
                i += 1;
            }
            ',' => {
                tokens.push(Token::Comma(pos));
                i += 1;
            }
            _ if ch.is_ascii_digit()
                || (ch == '.' && chars.get(i + 1).is_some_and(char::is_ascii_digit)) =>
            {
                let start = i;
                while i < chars.len() && chars[i].is_ascii_digit() {
                    i += 1;
                }
                if i < chars.len() && chars[i] == '.' {
                    i += 1;
                    let digits_start = i;
                    while i < chars.len() && chars[i].is_ascii_digit() {
                        i += 1;
                    }
                    if i == digits_start && start == i.saturating_sub(1) {
                        return Err(syntax("некорректное число", pos));
                    }
                }
                if i < chars.len() && matches!(chars[i], 'e' | 'E') {
                    let exp_pos = i;
                    i += 1;
                    if i < chars.len() && matches!(chars[i], '+' | '-') {
                        i += 1;
                    }
                    let digits_start = i;
                    while i < chars.len() && chars[i].is_ascii_digit() {
                        i += 1;
                    }
                    if i == digits_start {
                        return Err(syntax("некорректная экспонента числа", exp_pos + 1));
                    }
                }
                let text: String = chars[start..i].iter().collect();
                let value: f64 = text
                    .parse()
                    .map_err(|_| syntax(format!("некорректное число «{text}»"), pos))?;
                tokens.push(Token::Number(value, pos));
            }
            _ if ch.is_ascii_alphabetic() || ch == '_' => {
                let start = i;
                i += 1;
                while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                    i += 1;
                }
                let text: String = chars[start..i].iter().collect();
                tokens.push(Token::Ident(text, pos));
            }
            other => {
                return Err(syntax(format!("неожиданный символ «{other}»"), pos));
            }
        }
    }
    tokens.push(Token::Eof(chars.len() + 1));
    Ok(tokens)
}

// ==================== AST и парсер ====================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UnaryOp {
    Neg,
    Pos,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Pow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Func {
    Sqrt,
    Abs,
    Min,
    Max,
    Floor,
    Ceil,
    Round,
    Sin,
    Cos,
    Tan,
    Atan2,
}

impl Func {
    fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "sqrt" => Func::Sqrt,
            "abs" => Func::Abs,
            "min" => Func::Min,
            "max" => Func::Max,
            "floor" => Func::Floor,
            "ceil" => Func::Ceil,
            "round" => Func::Round,
            "sin" => Func::Sin,
            "cos" => Func::Cos,
            "tan" => Func::Tan,
            "atan2" => Func::Atan2,
            _ => return None,
        })
    }

    fn name(self) -> &'static str {
        match self {
            Func::Sqrt => "sqrt",
            Func::Abs => "abs",
            Func::Min => "min",
            Func::Max => "max",
            Func::Floor => "floor",
            Func::Ceil => "ceil",
            Func::Round => "round",
            Func::Sin => "sin",
            Func::Cos => "cos",
            Func::Tan => "tan",
            Func::Atan2 => "atan2",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Node {
    Number(f64),
    Var(String, usize),
    Unary {
        op: UnaryOp,
        expr: Box<Node>,
        pos: usize,
    },
    Binary {
        op: BinOp,
        left: Box<Node>,
        right: Box<Node>,
        pos: usize,
    },
    Call {
        func: Func,
        args: Vec<Node>,
        pos: usize,
    },
}

/// Разобранное выражение вместе с исходным текстом (для сообщений об ошибках).
#[derive(Debug, Clone, PartialEq)]
pub struct Ast {
    node: Node,
    source: String,
}

impl Ast {
    /// Идентификаторы параметров с позицией первого вхождения, по алфавиту.
    /// Константа `pi` в список не входит.
    pub fn idents(&self) -> Vec<(String, usize)> {
        let mut found: BTreeMap<String, usize> = BTreeMap::new();
        collect_idents(&self.node, &mut found);
        found.into_iter().collect()
    }

    /// Вычисляет значение выражения при заданных параметрах.
    pub fn evaluate(&self, vars: &BTreeMap<String, f64>) -> Result<f64, ExprError> {
        let value = eval_node(&self.node, vars, &self.source)?;
        if !value.is_finite() {
            return Err(ExprError::new(
                E_ARITHMETIC,
                format!(
                    "результат выражения «{}» не является конечным числом",
                    self.source
                ),
            ));
        }
        Ok(value)
    }
}

fn collect_idents(node: &Node, found: &mut BTreeMap<String, usize>) {
    match node {
        Node::Number(_) => {}
        Node::Var(name, pos) => {
            if name != "pi" {
                found.entry(name.clone()).or_insert(*pos);
            }
        }
        Node::Unary { expr, .. } => collect_idents(expr, found),
        Node::Binary { left, right, .. } => {
            collect_idents(left, found);
            collect_idents(right, found);
        }
        Node::Call { args, .. } => {
            for arg in args {
                collect_idents(arg, found);
            }
        }
    }
}

/// Разбирает строку в AST.
///
/// # Errors
/// [`ExprError`] с кодами `E035` (пусто), `E036` (синтаксис/лимиты).
pub fn parse(input: &str) -> Result<Ast, ExprError> {
    if input.trim().is_empty() {
        return Err(ExprError::new(E_EMPTY, "пустое выражение"));
    }
    if input.chars().count() > MAX_EXPRESSION_LEN {
        return Err(ExprError::new(
            E_SYNTAX,
            format!("выражение длиннее {MAX_EXPRESSION_LEN} символов"),
        ));
    }
    let tokens = tokenize(input)?;
    let mut parser = Parser {
        tokens,
        index: 0,
        depth: 0,
    };
    let node = parser.parse_expr()?;
    let next = parser.peek().clone();
    if !matches!(next, Token::Eof(_)) {
        return Err(syntax(
            format!("лишний текст «{}»", parser.describe(&next)),
            next.pos(),
        ));
    }
    Ok(Ast {
        node,
        source: input.to_string(),
    })
}

struct Parser {
    tokens: Vec<Token>,
    index: usize,
    depth: usize,
}

impl Parser {
    fn peek(&self) -> &Token {
        &self.tokens[self.index.min(self.tokens.len() - 1)]
    }

    fn advance(&mut self) -> Token {
        let token = self.peek().clone();
        if self.index + 1 < self.tokens.len() {
            self.index += 1;
        }
        token
    }

    fn describe(&self, token: &Token) -> String {
        match token {
            Token::Number(value, _) => value.to_string(),
            Token::Ident(name, _) => name.clone(),
            Token::Plus(_) => "+".to_string(),
            Token::Minus(_) => "-".to_string(),
            Token::Star(_) => "*".to_string(),
            Token::Slash(_) => "/".to_string(),
            Token::Caret(_) => "^".to_string(),
            Token::LParen(_) => "(".to_string(),
            Token::RParen(_) => ")".to_string(),
            Token::Comma(_) => ",".to_string(),
            Token::Eof(_) => "конец выражения".to_string(),
        }
    }

    fn enter(&mut self, pos: usize) -> Result<(), ExprError> {
        if self.depth >= MAX_EXPRESSION_DEPTH {
            return Err(syntax(
                format!("слишком глубокая вложенность выражения (предел {MAX_EXPRESSION_DEPTH})"),
                pos,
            ));
        }
        self.depth += 1;
        Ok(())
    }

    fn leave(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    fn parse_expr(&mut self) -> Result<Node, ExprError> {
        let pos = self.peek().pos();
        self.enter(pos)?;
        let result = self.parse_expr_inner();
        self.leave();
        result
    }

    fn parse_expr_inner(&mut self) -> Result<Node, ExprError> {
        let mut left = self.parse_term()?;
        loop {
            let op = match self.peek() {
                Token::Plus(_) => BinOp::Add,
                Token::Minus(_) => BinOp::Sub,
                _ => break,
            };
            let pos = self.advance().pos();
            let right = self.parse_term()?;
            left = Node::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
                pos,
            };
        }
        Ok(left)
    }

    fn parse_term(&mut self) -> Result<Node, ExprError> {
        let mut left = self.parse_unary()?;
        loop {
            let op = match self.peek() {
                Token::Star(_) => BinOp::Mul,
                Token::Slash(_) => BinOp::Div,
                _ => break,
            };
            let pos = self.advance().pos();
            let right = self.parse_unary()?;
            left = Node::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
                pos,
            };
        }
        Ok(left)
    }

    fn parse_unary(&mut self) -> Result<Node, ExprError> {
        let pos = self.peek().pos();
        self.enter(pos)?;
        let result = match self.peek() {
            Token::Minus(_) => {
                let pos = self.advance().pos();
                self.parse_unary().map(|expr| Node::Unary {
                    op: UnaryOp::Neg,
                    expr: Box::new(expr),
                    pos,
                })
            }
            Token::Plus(_) => {
                let pos = self.advance().pos();
                self.parse_unary().map(|expr| Node::Unary {
                    op: UnaryOp::Pos,
                    expr: Box::new(expr),
                    pos,
                })
            }
            _ => self.parse_power(),
        };
        self.leave();
        result
    }

    fn parse_power(&mut self) -> Result<Node, ExprError> {
        let base = self.parse_primary()?;
        if let Token::Caret(_) = self.peek() {
            let pos = self.advance().pos();
            let exponent = self.parse_unary()?;
            return Ok(Node::Binary {
                op: BinOp::Pow,
                left: Box::new(base),
                right: Box::new(exponent),
                pos,
            });
        }
        Ok(base)
    }

    fn parse_primary(&mut self) -> Result<Node, ExprError> {
        let token = self.advance();
        match token {
            Token::Number(value, _) => Ok(Node::Number(value)),
            Token::Ident(name, pos) => {
                if matches!(self.peek(), Token::LParen(_)) {
                    let func = Func::from_name(&name).ok_or_else(|| {
                        if name == "pi" {
                            ExprError::new(
                                E_RESERVED,
                                format!("имя «pi» зарезервировано (колонка {pos})"),
                            )
                        } else {
                            syntax(format!("неизвестная функция «{name}»"), pos)
                        }
                    })?;
                    self.advance(); // '('
                    let mut args = Vec::new();
                    if matches!(self.peek(), Token::RParen(_)) {
                        let end = self.advance().pos();
                        return Err(syntax(
                            format!("функция «{}»: нужен хотя бы один аргумент", func.name()),
                            end,
                        ));
                    }
                    loop {
                        args.push(self.parse_expr()?);
                        match self.peek() {
                            Token::Comma(_) => {
                                self.advance();
                            }
                            Token::RParen(_) => {
                                self.advance();
                                break;
                            }
                            other => {
                                return Err(syntax(
                                    format!(
                                        "в вызове «{}» ожидается «,» или «)», получено «{}»",
                                        func.name(),
                                        self.describe(other)
                                    ),
                                    other.pos(),
                                ));
                            }
                        }
                    }
                    Ok(Node::Call { func, args, pos })
                } else {
                    if Func::from_name(&name).is_some() {
                        return Err(syntax(
                            format!("функция «{name}» вызвана без аргументов"),
                            pos,
                        ));
                    }
                    Ok(Node::Var(name, pos))
                }
            }
            Token::LParen(pos) => {
                let expr = self.parse_expr()?;
                match self.peek() {
                    Token::RParen(_) => {
                        self.advance();
                        Ok(expr)
                    }
                    other => Err(syntax(
                        format!("ожидается «)», получено «{}»", self.describe(other)),
                        if matches!(other, Token::Eof(_)) {
                            pos
                        } else {
                            other.pos()
                        },
                    )),
                }
            }
            Token::Eof(pos) => Err(syntax("ожидается выражение", pos)),
            other => Err(syntax(
                format!(
                    "ожидается число, имя или «(», получено «{}»",
                    self.describe(&other)
                ),
                other.pos(),
            )),
        }
    }
}

// ==================== Вычисление ====================

fn unknown_var(name: &str, pos: usize, source: &str, vars: &BTreeMap<String, f64>) -> ExprError {
    let available = if vars.is_empty() {
        "нет".to_string()
    } else {
        vars.keys().cloned().collect::<Vec<_>>().join(", ")
    };
    ExprError::new(
        E_UNKNOWN_PARAM,
        format!(
            "неизвестный параметр «{name}» в выражении «{source}» (колонка {pos}); есть: {available}"
        ),
    )
}

fn eval_node(node: &Node, vars: &BTreeMap<String, f64>, source: &str) -> Result<f64, ExprError> {
    match node {
        Node::Number(value) => Ok(*value),
        Node::Var(name, pos) => {
            if name == "pi" {
                return Ok(std::f64::consts::PI);
            }
            vars.get(name)
                .copied()
                .ok_or_else(|| unknown_var(name, *pos, source, vars))
        }
        Node::Unary { op, expr, .. } => {
            let value = eval_node(expr, vars, source)?;
            Ok(match op {
                UnaryOp::Neg => -value,
                UnaryOp::Pos => value,
            })
        }
        Node::Binary {
            op,
            left,
            right,
            pos,
        } => {
            let a = eval_node(left, vars, source)?;
            let b = eval_node(right, vars, source)?;
            let value = match op {
                BinOp::Add => a + b,
                BinOp::Sub => a - b,
                BinOp::Mul => a * b,
                BinOp::Div => {
                    if b == 0.0 {
                        return Err(ExprError::new(
                            E_ARITHMETIC,
                            format!("деление на ноль в выражении «{source}» (колонка {pos})"),
                        ));
                    }
                    a / b
                }
                BinOp::Pow => {
                    if a == 0.0 && b < 0.0 {
                        return Err(ExprError::new(
                            E_ARITHMETIC,
                            format!("деление на ноль в выражении «{source}» (колонка {pos})"),
                        ));
                    }
                    a.powf(b)
                }
            };
            if !value.is_finite() {
                return Err(ExprError::new(
                    E_ARITHMETIC,
                    format!(
                        "результат выражения «{source}» не является конечным числом (колонка {pos})"
                    ),
                ));
            }
            Ok(value)
        }
        Node::Call { func, args, pos } => {
            let mut values = Vec::with_capacity(args.len());
            for arg in args {
                values.push(eval_node(arg, vars, source)?);
            }
            let expected = match func {
                Func::Atan2 => Some(2usize),
                Func::Sqrt
                | Func::Abs
                | Func::Floor
                | Func::Ceil
                | Func::Round
                | Func::Sin
                | Func::Cos
                | Func::Tan => Some(1),
                Func::Min | Func::Max => None,
            };
            if let Some(expected) = expected
                && values.len() != expected
            {
                return Err(ExprError::new(
                    E_SYNTAX,
                    format!(
                        "функция «{}»: ожидается {expected} аргумент(ов), получено {} (колонка {pos})",
                        func.name(),
                        values.len()
                    ),
                ));
            }
            if values.is_empty() {
                return Err(ExprError::new(
                    E_SYNTAX,
                    format!("функция «{}»: нужен хотя бы один аргумент", func.name()),
                ));
            }
            let value = match func {
                Func::Sqrt => {
                    let x = values[0];
                    if x < 0.0 {
                        return Err(ExprError::new(
                            E_ARITHMETIC,
                            format!(
                                "sqrt от отрицательного числа {x} в выражении «{source}» (колонка {pos})"
                            ),
                        ));
                    }
                    x.sqrt()
                }
                Func::Abs => values[0].abs(),
                Func::Min => values.iter().copied().fold(f64::INFINITY, f64::min),
                Func::Max => values.iter().copied().fold(f64::NEG_INFINITY, f64::max),
                Func::Floor => values[0].floor(),
                Func::Ceil => values[0].ceil(),
                Func::Round => values[0].round(),
                Func::Sin => values[0].to_radians().sin(),
                Func::Cos => values[0].to_radians().cos(),
                Func::Tan => values[0].to_radians().tan(),
                Func::Atan2 => values[0].atan2(values[1]).to_degrees(),
            };
            if !value.is_finite() {
                return Err(ExprError::new(
                    E_ARITHMETIC,
                    format!(
                        "результат «{}» в выражении «{source}» не является конечным числом (колонка {pos})",
                        func.name()
                    ),
                ));
            }
            Ok(value)
        }
    }
}

/// Разбирает и вычисляет выражение при заданной таблице параметров.
///
/// # Errors
/// [`ExprError`] с кодами `E030`, `E032`, `E033`, `E035`, `E036`.
pub fn evaluate(input: &str, vars: &BTreeMap<String, f64>) -> Result<f64, ExprError> {
    let ast = parse(input)?;
    ast.evaluate(vars)
}

// ==================== Разрешение таблицы параметров ====================

/// Результат разрешения таблицы: значения и ошибки по каждому имени.
#[derive(Debug, Clone, Default)]
pub struct ResolvedTable {
    /// Успешно вычисленные значения.
    pub values: BTreeMap<String, f64>,
    /// Ошибки по параметрам (включая зависимые от сломанных).
    pub errors: BTreeMap<String, ExprError>,
    /// Общая ошибка таблицы (например, превышен предел числа параметров).
    pub fatal: Option<ExprError>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Color {
    White,
    Gray,
    Black,
}

enum ParamAst {
    Number(f64),
    Expr { ast: Ast, deps: Vec<String> },
    Invalid(ExprError),
}

/// Разрешает таблицу параметров и возвращает значения/ошибки по каждому
/// имени (для `qc params list` и MCP). Порядок — по алфавиту (`BTreeMap`).
pub fn resolve_parameters_detailed(params: &BTreeMap<String, ParamValue>) -> ResolvedTable {
    let mut table = ResolvedTable::default();
    if params.len() > MAX_PARAMETERS {
        table.fatal = Some(ExprError::new(
            E_PARAM_LIMIT,
            format!(
                "таблица параметров содержит {} параметров — предел {MAX_PARAMETERS}",
                params.len()
            ),
        ));
        return table;
    }
    let available = params.keys().cloned().collect::<Vec<_>>().join(", ");
    let available = if available.is_empty() {
        "нет".to_string()
    } else {
        available
    };

    let mut prepared: BTreeMap<String, ParamAst> = BTreeMap::new();
    for (name, value) in params {
        if let Err(err) = validate_name(name) {
            prepared.insert(name.clone(), ParamAst::Invalid(err));
            continue;
        }
        match value {
            ParamValue::Number(number) => {
                if number.is_finite() {
                    prepared.insert(name.clone(), ParamAst::Number(*number));
                } else {
                    prepared.insert(
                        name.clone(),
                        ParamAst::Invalid(ExprError::new(
                            E_ARITHMETIC,
                            format!("параметр «{name}»: значение не является конечным числом"),
                        )),
                    );
                }
            }
            ParamValue::Text(text) => {
                if text.trim().is_empty() {
                    prepared.insert(
                        name.clone(),
                        ParamAst::Invalid(ExprError::new(
                            E_EMPTY,
                            format!("пустое выражение у параметра «{name}»"),
                        )),
                    );
                    continue;
                }
                let ast = match parse(text) {
                    Ok(ast) => ast,
                    Err(err) => {
                        prepared.insert(
                            name.clone(),
                            ParamAst::Invalid(ExprError::new(
                                err.code,
                                format!("параметр «{name}»: {}", err.message),
                            )),
                        );
                        continue;
                    }
                };
                let mut unknown = None;
                for (ident, pos) in ast.idents() {
                    if !params.contains_key(&ident) {
                        unknown = Some(ExprError::new(
                            E_UNKNOWN_PARAM,
                            format!(
                                "неизвестный параметр «{ident}» в параметре «{name}» «{text}» (колонка {pos}); есть: {available}"
                            ),
                        ));
                        break;
                    }
                }
                if let Some(err) = unknown {
                    prepared.insert(name.clone(), ParamAst::Invalid(err));
                    continue;
                }
                let deps = ast.idents().into_iter().map(|(ident, _)| ident).collect();
                prepared.insert(name.clone(), ParamAst::Expr { ast, deps });
            }
        }
    }

    let mut state: BTreeMap<String, Color> = params
        .keys()
        .map(|name| (name.clone(), Color::White))
        .collect();
    let mut memo: BTreeMap<String, Result<f64, ExprError>> = BTreeMap::new();

    // Итеративный (без рекурсии) обход зависимостей параметра: явный стек
    // кадров + мемоизация. Глубина ограничена `MAX_PARAMETER_DEPTH`, чтобы
    // длинные цепочки не переполняли стек и не подвешивали разрешение.
    fn visit_iterative(
        root: &str,
        prepared: &BTreeMap<String, ParamAst>,
        state: &mut BTreeMap<String, Color>,
        memo: &mut BTreeMap<String, Result<f64, ExprError>>,
    ) -> Result<f64, ExprError> {
        struct Frame {
            name: String,
            deps: Vec<String>,
            next: usize,
            failure: Option<ExprError>,
        }

        if let Some(result) = memo.get(root) {
            return result.clone();
        }
        let mut stack: Vec<Frame> = Vec::new();
        let mut pending: Option<String> = Some(root.to_string());
        let mut result: Option<Result<f64, ExprError>> = None;

        loop {
            if let Some(name) = pending.take() {
                if let Some(known) = memo.get(&name) {
                    result = Some(known.clone());
                } else if state.get(&name).copied() == Some(Color::Gray) {
                    let start = stack
                        .iter()
                        .position(|frame| frame.name == name)
                        .unwrap_or(0);
                    let mut chain: Vec<String> = stack[start..]
                        .iter()
                        .map(|frame| frame.name.clone())
                        .collect();
                    chain.push(name.clone());
                    result = Some(Err(ExprError::new(
                        E_CYCLE,
                        format!("цикл параметров: {}", chain.join(" → ")),
                    )));
                } else if stack.len() >= MAX_PARAMETER_DEPTH {
                    result = Some(Err(ExprError::new(
                        E_PARAM_LIMIT,
                        format!(
                            "цепочка параметров длиннее предела {MAX_PARAMETER_DEPTH} (параметр «{name}»)"
                        ),
                    )));
                } else {
                    match prepared.get(&name) {
                        Some(ParamAst::Number(value)) => {
                            let outcome = Ok(*value);
                            state.insert(name.clone(), Color::Black);
                            memo.insert(name.clone(), outcome.clone());
                            result = Some(outcome);
                        }
                        Some(ParamAst::Invalid(err)) => {
                            let outcome = Err(err.clone());
                            state.insert(name.clone(), Color::Black);
                            memo.insert(name.clone(), outcome.clone());
                            result = Some(outcome);
                        }
                        Some(ParamAst::Expr { deps, .. }) => {
                            state.insert(name.clone(), Color::Gray);
                            stack.push(Frame {
                                name: name.clone(),
                                deps: deps.clone(),
                                next: 0,
                                failure: None,
                            });
                            continue;
                        }
                        None => {
                            let outcome = Err(unknown_var(&name, 1, &name, &BTreeMap::new()));
                            state.insert(name.clone(), Color::Black);
                            memo.insert(name.clone(), outcome.clone());
                            result = Some(outcome);
                        }
                    }
                }
            }

            if let Some(outcome) = result.take() {
                if let Some(frame) = stack.last_mut() {
                    if let Err(err) = outcome {
                        if frame.failure.is_none() {
                            frame.failure = Some(err);
                        }
                        frame.next = frame.deps.len();
                    }
                } else {
                    return outcome;
                }
            }

            let Some(frame) = stack.last_mut() else {
                return Err(ExprError::new(
                    E_SYNTAX,
                    "внутренняя ошибка разрешения параметров".to_string(),
                ));
            };
            if frame.failure.is_some() || frame.next >= frame.deps.len() {
                let frame = stack.pop().expect("стек кадров не пуст");
                let outcome = if let Some(err) = frame.failure {
                    Err(err)
                } else {
                    match prepared.get(&frame.name) {
                        Some(ParamAst::Expr { ast, deps }) => {
                            let mut env: BTreeMap<String, f64> = BTreeMap::new();
                            let mut failure = None;
                            for dep in deps {
                                match memo.get(dep) {
                                    Some(Ok(value)) => {
                                        env.insert(dep.clone(), *value);
                                    }
                                    Some(Err(err)) => {
                                        failure = Some(err.clone());
                                        break;
                                    }
                                    None => {
                                        failure = Some(unknown_var(
                                            &frame.name,
                                            1,
                                            &frame.name,
                                            &BTreeMap::new(),
                                        ));
                                        break;
                                    }
                                }
                            }
                            match failure {
                                Some(err) => Err(err),
                                None => match ast.evaluate(&env) {
                                    Ok(value) => Ok(value),
                                    Err(err) => Err(ExprError::new(
                                        err.code,
                                        format!("параметр «{}»: {}", frame.name, err.message),
                                    )),
                                },
                            }
                        }
                        _ => Err(unknown_var(&frame.name, 1, &frame.name, &BTreeMap::new())),
                    }
                };
                state.insert(frame.name.clone(), Color::Black);
                memo.insert(frame.name.clone(), outcome.clone());
                result = Some(outcome);
            } else {
                let dep = frame.deps[frame.next].clone();
                frame.next += 1;
                pending = Some(dep);
            }
        }
    }

    for name in params.keys() {
        let result = visit_iterative(name, &prepared, &mut state, &mut memo);
        match result {
            Ok(value) => {
                table.values.insert(name.clone(), value);
            }
            Err(err) => {
                table.errors.insert(name.clone(), err);
            }
        }
    }
    table
}

/// Разрешает таблицу параметров; при ошибке возвращает первую по алфавиту.
///
/// # Errors
/// [`ExprError`] с кодами `E030`–`E037`.
pub fn resolve_parameters(
    params: &BTreeMap<String, ParamValue>,
) -> Result<BTreeMap<String, f64>, ExprError> {
    let table = resolve_parameters_detailed(params);
    if let Some(err) = table.fatal {
        return Err(err);
    }
    for name in params.keys() {
        if let Some(err) = table.errors.get(name) {
            return Err(err.clone());
        }
    }
    Ok(table.values)
}
