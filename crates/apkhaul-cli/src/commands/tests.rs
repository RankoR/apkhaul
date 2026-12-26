use super::{MAX_WIDTH, table};

fn lines(rows: &[[&str; 2]]) -> Vec<String> {
    table(rows.iter().map(|row| row.map(str::to_owned)).collect())
}

#[test]
fn columns_are_as_wide_as_their_values() {
    assert_eq!(
        lines(&[["a", "b"], ["bcd", ""], ["\u{e9}", "e"]]),
        ["a    b", "bcd", "\u{e9}    e"]
    );
}

#[test]
fn a_long_value_does_not_stretch_the_other_lines() {
    let long = "9".repeat(usize::from(u16::MAX) + 1);

    let lines = lines(&[["a", "b"], [&long, "c"], ["d", &long]]);

    assert_eq!(lines[0], format!("{:MAX_WIDTH$}  b", "a"));
    assert_eq!(lines[1], format!("{long}  c"));
    assert_eq!(lines[2], format!("{:MAX_WIDTH$}  {long}", "d"));
}
