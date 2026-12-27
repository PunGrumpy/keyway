const MIN_LENGTH: usize = 3;

/// `typed` is `word` with one typing slip: a letter too many, missing or wrong, or two neighbours
/// swapped. Under three letters nothing is.
pub fn is_typo(typed: &[char], word: &[char]) -> bool {
    typed.len() >= MIN_LENGTH && one_edit_apart(typed, word)
}

fn one_edit_apart(a: &[char], b: &[char]) -> bool {
    match a.len().abs_diff(b.len()) {
        0 => {
            let mut differing = (0..a.len()).filter(|&at| a[at] != b[at]);
            match (differing.next(), differing.next(), differing.next()) {
                (Some(_), None, _) => true,
                (Some(first), Some(second), None) => {
                    second == first + 1 && a[first] == b[second] && a[second] == b[first]
                }
                _ => false,
            }
        }
        1 => {
            let (long, short) = if a.len() > b.len() { (a, b) } else { (b, a) };
            let shared = long.iter().zip(short).take_while(|(x, y)| x == y).count();
            long[shared + 1..] == short[shared..]
        }
        _ => false,
    }
}
