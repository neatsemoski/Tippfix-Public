//! Deutsche Tastatur (QWERTZ): welche Tasten liegen nebeneinander?

const ROWS: [(&str, f32); 4] = [
    ("1234567890ß", 0.0),
    ("qwertzuiopü", 0.25),
    ("asdfghjklöä", 0.5),
    ("yxcvbnm", 0.75),
];

fn pos(c: char) -> Option<(f32, f32)> {
    let c = c.to_lowercase().next()?;
    for (row, (keys, offset)) in ROWS.iter().enumerate() {
        if let Some(col) = keys.chars().position(|k| k == c) {
            return Some((col as f32 + offset, row as f32));
        }
    }
    None
}

/// Liegen die beiden Tasten direkt nebeneinander (auch schräg)?
pub fn neighbors(a: char, b: char) -> bool {
    match (pos(a), pos(b)) {
        (Some((ax, ay)), Some((bx, by))) => {
            let dx = ax - bx;
            let dy = ay - by;
            let d = (dx * dx + dy * dy).sqrt();
            d > 0.0 && d <= 1.2
        }
        _ => false,
    }
}

/// Alle Nachbartasten einer Taste (für den Test-Generator).
pub fn neighbor_keys(c: char) -> Vec<char> {
    ROWS.iter()
        .flat_map(|(keys, _)| keys.chars())
        .filter(|&k| k.is_alphabetic() && neighbors(c, k))
        .collect()
}

/// Umlaut ohne Punkte getippt (ä↔a, ö↔o, ü↔u, ß↔s)?
pub fn umlaut_pair(a: char, b: char) -> bool {
    matches!(
        (a, b),
        ('ä', 'a') | ('a', 'ä') | ('ö', 'o') | ('o', 'ö') | ('ü', 'u') | ('u', 'ü') | ('ß', 's') | ('s', 'ß')
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn qwertz() {
        assert!(neighbors('z', 'u'));
        assert!(neighbors('n', 'b'));
        assert!(neighbors('y', 'a'));
        assert!(!neighbors('y', 'z'));
        assert!(!neighbors('a', 'p'));
    }
}
