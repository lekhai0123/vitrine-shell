//! Local calculator: + - * / % ^ parentheses, implicit percent, functions. No network, no eval.

struct P<'a> {
    s: &'a [u8],
    i: usize,
    depth: usize,
}

/// `None` unless the input is an arithmetic expression with at least one operator or function.
pub fn eval(input: &str) -> Option<f64> {
    let t = input.trim().trim_start_matches('=').replace('×', "*").replace('÷', "/").replace('−', "-");
    if t.len() > 200 || !t.bytes().any(|b| b.is_ascii_digit() || b == b'p') {
        return None;
    }
    let body = t.trim_start_matches('-');
    if !body.bytes().any(|b| b"+-*/%^(".contains(&b)) {
        return None;
    }
    let mut p = P { s: t.as_bytes(), i: 0, depth: 0 };
    let v = p.sum()?;
    p.ws();
    (p.i == p.s.len() && v.is_finite()).then_some(v)
}

pub fn format(v: f64) -> String {
    if v == v.trunc() && v.abs() < 1e15 {
        return format!("{v:.0}");
    }
    let s = format!("{v:.10}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "0" || s == "-0" { format!("{v:e}") } else { s.to_string() }
}

impl P<'_> {
    fn ws(&mut self) {
        while self.s.get(self.i) == Some(&b' ') {
            self.i += 1;
        }
    }
    fn eat(&mut self, c: u8) -> bool {
        self.ws();
        let hit = self.s.get(self.i) == Some(&c);
        self.i += usize::from(hit);
        hit
    }
    fn sum(&mut self) -> Option<f64> {
        let mut v = self.product()?;
        loop {
            if self.eat(b'+') {
                v += self.product()?;
            } else if self.eat(b'-') {
                v -= self.product()?;
            } else {
                return Some(v);
            }
        }
    }
    fn product(&mut self) -> Option<f64> {
        let mut v = self.unary()?;
        loop {
            if self.eat(b'*') {
                v *= self.unary()?;
            } else if self.eat(b'/') {
                v /= self.unary()?;
            } else if self.eat(b'%') {
                // "10 % 3" is modulo, "50%" is a percentage.
                self.ws();
                match self.s.get(self.i) {
                    Some(c) if c.is_ascii_digit() || *c == b'(' => v %= self.unary()?,
                    _ => v /= 100.0,
                }
            } else {
                return Some(v);
            }
        }
    }
    fn unary(&mut self) -> Option<f64> {
        self.depth += 1;
        if self.depth > 64 {
            return None;
        }
        let r = if self.eat(b'-') {
            self.unary().map(|v| -v)
        } else if self.eat(b'+') {
            self.unary()
        } else {
            self.power()
        };
        self.depth -= 1;
        r
    }
    fn power(&mut self) -> Option<f64> {
        let v = self.atom()?;
        if self.eat(b'^') { Some(v.powf(self.unary()?)) } else { Some(v) }
    }
    fn atom(&mut self) -> Option<f64> {
        self.ws();
        if self.eat(b'(') {
            let v = self.sum()?;
            return self.eat(b')').then_some(v);
        }
        let start = self.i;
        while self.s.get(self.i).is_some_and(u8::is_ascii_alphabetic) {
            self.i += 1;
        }
        if self.i > start {
            let name = std::str::from_utf8(&self.s[start..self.i]).ok()?;
            if name == "pi" {
                return Some(std::f64::consts::PI);
            }
            if !self.eat(b'(') {
                return None;
            }
            let v = self.sum()?;
            if !self.eat(b')') {
                return None;
            }
            return match name {
                "sqrt" => Some(v.sqrt()),
                "sin" => Some(v.sin()),
                "cos" => Some(v.cos()),
                "tan" => Some(v.tan()),
                "ln" => Some(v.ln()),
                "log" => Some(v.log10()),
                "abs" => Some(v.abs()),
                _ => None,
            };
        }
        while self.s.get(self.i).is_some_and(|c| c.is_ascii_digit() || *c == b'.') {
            self.i += 1;
        }
        std::str::from_utf8(&self.s[start..self.i]).ok()?.parse().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn arithmetic() {
        for (e, v) in [
            ("1+2*3", 7.0),
            ("(1+2)*3", 9.0),
            ("2^3^2", 512.0),
            ("-2^2", -4.0),
            ("10 % 3", 1.0),
            ("200*15%", 30.0),
            ("sqrt(16)+1", 5.0),
            ("6 ÷ 4", 1.5),
            ("= 5-8", -3.0),
        ] {
            assert_eq!(eval(e), Some(v), "{e}");
        }
    }
    #[test]
    fn not_expressions() {
        for e in ["", "2024", "-5", "report", "a+b", "1/0", "1+", "(1", "c++", "2024-report", "project-x"] {
            assert_eq!(eval(e), None, "{e}");
        }
        assert_eq!(eval(&"(".repeat(199)), None);
    }
    #[test]
    fn formatting() {
        assert_eq!(format(0.1 + 0.2), "0.3");
        assert_eq!(format(7.0), "7");
        assert_eq!(format(1e-12), "1e-12");
    }
}
