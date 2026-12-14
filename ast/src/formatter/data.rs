//! Layout for generated data without source line hints. Keep the ordinary
//! value writer for table elements so source maps cover the same literals.

use std::fmt::{self, Write};

use super::{Formatter, IndentationMode, PREFERRED_LINE_WIDTH};
use crate::source_lines::{Entries, Start};
use crate::{Literal, RValue, Table};

impl<W: fmt::Write> Formatter<'_, W> {
    fn data_indent(&self) -> usize {
        let unit = match self.indentation_mode {
            IndentationMode::Tab => 4,
            IndentationMode::Spaces(n) => usize::from(n),
        };
        (self.indentation_level + 1) * unit
    }

    pub(super) fn numeric_rows(&self, table: &Table) -> Option<Entries> {
        if self.layout_budget.is_some() || table.0.len() < 32 {
            return None;
        }
        let mut widths = Vec::with_capacity(table.0.len());
        let mut text = String::new();
        for (_, value) in &table.0 {
            let RValue::Literal(lit @ (Literal::Number(_) | Literal::Integer(_))) = value else {
                return None;
            };
            text.clear();
            write!(text, "{lit}").ok()?;
            widths.push(text.len() + 2);
        }
        let limit = (PREFERRED_LINE_WIDTH + 1).saturating_sub(self.data_indent());
        let columns = [16, 12, 8, 6, 4, 3, 2].into_iter().find(|&columns| {
            widths
                .chunks(columns)
                .all(|row| row.iter().sum::<usize>() <= limit)
        })?;
        let mut starts = vec![Start::SameLine; table.0.len()];
        for row in starts.chunks_mut(columns) {
            row[0] = Start::Line;
        }
        Some(Entries {
            starts,
            lines: vec![None; table.0.len()],
        })
    }

    pub(super) fn format_literal(&mut self, literal: &Literal) -> fmt::Result {
        let Literal::String(bytes) = literal else {
            return write!(self.output, "{literal}");
        };
        if self.layout_budget.is_some()
            || bytes.len() < 256
            || (!bytes.contains(&0) && std::str::from_utf8(bytes).is_ok())
        {
            return write!(self.output, "{literal}");
        }

        // In a binary literal, backslash-z consumes subsequent whitespace.
        // Wrap only between complete tokens. The first payload space after
        // a break needs a decimal escape, including before another digit.
        let mut column = self.column() + 1;
        let mut token = String::with_capacity(4);
        self.output.write_char('"')?;
        for (index, &byte) in bytes.iter().enumerate() {
            token.clear();
            if byte == b' ' || (byte.is_ascii_graphic() && !matches!(byte, b'"' | b'\\')) {
                token.push(char::from(byte));
            } else {
                Self::write_escaped_byte(&mut token, byte, bytes.get(index + 1).copied())?;
            }
            if column + token.len() + 2 > PREFERRED_LINE_WIDTH {
                // A source comment here would become part of the literal.
                writeln!(self.output, "\\z")?;
                self.indentation_mode
                    .display(&mut self.output, self.indentation_level + 1)?;
                column = self.data_indent();
                if byte == b' ' {
                    token.clear();
                    token.push_str("\\032");
                }
            }
            self.output.write_str(&token)?;
            column += token.len();
        }
        self.output.write_char('"')
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Block, Return};

    fn render(value: RValue) -> String {
        Block(vec![Return::new(vec![value]).into()]).to_string()
    }

    #[test]
    fn long_numeric_arrays_share_rows_without_losing_values() {
        let fields = (0..81)
            .map(|n| (None, Literal::Number(f64::from(n)).into()))
            .collect();
        let text = render(Table::new(fields).into());
        assert!(text.lines().count() < 12);
        let values: Vec<_> = text
            .split(|ch: char| !ch.is_ascii_digit())
            .filter(|s| !s.is_empty())
            .map(|s| s.parse::<usize>().unwrap())
            .collect();
        assert_eq!(values, (0..81).collect::<Vec<_>>());
    }

    #[test]
    fn short_and_mixed_tables_keep_the_existing_layout() {
        let mut fields = vec![(None, RValue::Literal(Literal::Number(1.0))); 12];
        assert_eq!(
            render(Table::new(fields.clone()).into()).lines().count(),
            14
        );
        fields.resize(48, (None, RValue::Literal(Literal::Boolean(false))));
        assert_eq!(render(Table::new(fields).into()).lines().count(), 50);
    }

    #[test]
    fn binary_wrapping_cannot_swallow_a_payload_space() {
        let mut bytes = vec![0xff, b'\\', b'"', b'0', 0, b'1'];
        bytes.extend([b' '; 540]);
        let text = render(Literal::String(bytes).into());
        assert!(text.contains(r#"\255\\\"0\0001"#));
        assert!(text.contains("\\z\n\t\\032"));
        assert!(!text.contains(" .. "));
        assert!(text.lines().count() > 4);
        let ordinary = render(Literal::String(vec![b' '; 540]).into());
        assert_eq!(ordinary.lines().count(), 1);
    }
}
