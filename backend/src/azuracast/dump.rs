//! Reads what `mariadb-dump` and `mysqldump` write, from front to back. One
//! statement can hold a whole table, so only one row is in memory at a time.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::ops::Range;
use std::path::Path;

use chrono::{DateTime, NaiveDateTime, Utc};

use super::error::ImportError;

const BUFFER_BYTES: usize = 256 * 1024;

// What a damaged or malicious dump may keep in memory. Lyrics and style sheets
// are far smaller.
const MAX_VALUE_BYTES: usize = 16 * 1024 * 1024;
const MAX_ROW_BYTES: usize = 64 * 1024 * 1024;

type Visit<'a> = dyn FnMut(&str, &Row<'_>) -> Result<(), ImportError> + 'a;

/// One row of a table. Values are asked for by the name of their column,
/// because tables differ between versions of AzuraCast.
pub(super) struct Row<'a> {
    columns: &'a HashMap<String, Option<usize>>,
    /// The values one after the other.
    text: &'a str,
    cells: &'a [Option<Range<usize>>],
}

impl Row<'_> {
    /// Whether the table has the column at all.
    pub fn has(&self, column: &str) -> bool {
        self.columns.contains_key(column)
    }

    /// `None` for NULL and for unknown columns.
    pub fn text(&self, column: &str) -> Option<&str> {
        let place = (*self.columns.get(column)?)?;
        let range = self.cells.get(place)?.clone()?;
        Some(&self.text[range])
    }

    pub fn int(&self, column: &str) -> Option<i64> {
        self.text(column)?.parse().ok()
    }

    pub fn float(&self, column: &str) -> Option<f64> {
        self.text(column)?.parse().ok().filter(|value: &f64| value.is_finite())
    }

    /// False for NULL and for unknown columns.
    pub fn flag(&self, column: &str) -> bool {
        self.int(column).is_some_and(|value| value != 0)
    }

    /// Takes texts like `2026-12-28 22:57:16.999156`, which are in UTC, and
    /// seconds since 1970, which AzuraCast stored before 2025 with 0 for none.
    pub fn time(&self, column: &str) -> Option<DateTime<Utc>> {
        let text = self.text(column)?;
        match text.parse::<i64>() {
            Ok(0) => None,
            Ok(seconds) => DateTime::from_timestamp(seconds, 0),
            Err(_) => NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S%.f")
                .ok()
                .map(|time| time.and_utc()),
        }
    }

    /// `None` for JSON's `null` as well.
    pub fn json(&self, column: &str) -> Option<serde_json::Value> {
        serde_json::from_str(self.text(column)?)
            .ok()
            .filter(|value: &serde_json::Value| !value.is_null())
    }
}

/// Hands every row of the named tables to `visit`, in the order of the dump.
/// Tables that do not exist are left out. Returns the names of all tables.
pub(super) fn read_rows(dump: &Path, tables: &[&str], visit: &mut Visit<'_>) -> Result<HashSet<String>, ImportError> {
    let file = File::open(dump).map_err(|error| ImportError::io(dump, error))?;
    scan(BufReader::with_capacity(BUFFER_BYTES, file), dump, tables, visit)
}

fn scan<R: BufRead>(input: R, path: &Path, wanted: &[&str], visit: &mut Visit<'_>) -> Result<HashSet<String>, ImportError> {
    let mut scanner = Scanner { input, path };
    let mut tables: HashMap<String, Vec<String>> = HashMap::new();
    let mut layout: Option<Layout> = None;
    let mut cells = Cells::default();
    loop {
        scanner.gap()?;
        if scanner.peek()?.is_none() {
            return Ok(tables.into_keys().collect());
        }
        match scanner.word()?.as_str() {
            "CREATE" => {
                if scanner.keywords()? {
                    let table = scanner.name()?;
                    let columns = scanner.columns()?;
                    tables.insert(table, columns);
                }
                scanner.skip_to(b";")?;
            }
            "INSERT" | "REPLACE" => {
                scanner.keywords()?;
                let table = scanner.name()?;
                if !wanted.contains(&table.as_str()) {
                    scanner.skip_to(b";")?;
                    continue;
                }
                let listed = scanner.listed_columns()?;
                if scanner.word()? != "VALUES" {
                    return Err(damaged());
                }
                let known = layout.take().filter(|known| known.table == table && known.listed == listed);
                let current = known.unwrap_or_else(|| Layout::new(tables.get(&table), table, listed));
                scanner.rows(&current, &mut cells, visit)?;
                layout = Some(current);
            }
            "DELIMITER" => scanner.skip_routine()?,
            _ => {
                scanner.skip_to(b";")?;
            }
        }
    }
}

fn damaged() -> ImportError {
    ImportError::Invalid("the SQL dump is damaged".into())
}

fn cut_off() -> ImportError {
    ImportError::Invalid("the SQL dump ends in the middle of a statement".into())
}

/// Where the columns of a table are in the rows of a statement.
struct Layout {
    table: String,
    /// The columns the statement names, if it does.
    listed: Vec<String>,
    /// `None` for columns the statement leaves out.
    columns: HashMap<String, Option<usize>>,
    width: usize,
}

impl Layout {
    fn new(created: Option<&Vec<String>>, table: String, listed: Vec<String>) -> Self {
        let created = created.map_or(&[][..], Vec::as_slice);
        let mut columns: HashMap<String, Option<usize>> = created.iter().map(|column| (column.clone(), None)).collect();
        let order = if listed.is_empty() { created } else { &listed };
        for (place, column) in order.iter().enumerate() {
            columns.insert(column.clone(), Some(place));
        }
        let width = order.len();
        Self {
            table,
            listed,
            columns,
            width,
        }
    }
}

/// The values of the current row. Its memory is used again for the next one.
#[derive(Default)]
struct Cells {
    /// With a zero byte after each value, so that a character cut in half at
    /// the end of one cannot be completed by the next.
    bytes: Vec<u8>,
    ranges: Vec<Option<Range<usize>>>,
}

/// Replaces invalid characters.
fn repair(bytes: &[u8], ranges: &mut [Option<Range<usize>>]) -> String {
    let mut text = String::with_capacity(bytes.len());
    for range in ranges.iter_mut().flatten() {
        let start = text.len();
        text.push_str(&String::from_utf8_lossy(&bytes[range.clone()]));
        *range = start..text.len();
    }
    text
}

struct Scanner<'a, R> {
    input: R,
    path: &'a Path,
}

impl<R: BufRead> Scanner<'_, R> {
    /// What is buffered, empty at the end of the dump only.
    fn buffered(&mut self) -> Result<&[u8], ImportError> {
        let path = self.path;
        self.input.fill_buf().map_err(|error| ImportError::io(path, error))
    }

    /// The same within a statement, where the dump must not end.
    fn chunk(&mut self) -> Result<&[u8], ImportError> {
        let chunk = self.buffered()?;
        if chunk.is_empty() {
            Err(cut_off())
        } else {
            Ok(chunk)
        }
    }

    fn peek(&mut self) -> Result<Option<u8>, ImportError> {
        Ok(self.buffered()?.first().copied())
    }

    fn byte(&mut self) -> Result<u8, ImportError> {
        let byte = self.chunk()?[0];
        self.input.consume(1);
        Ok(byte)
    }

    /// The next byte that is no white space.
    fn symbol(&mut self) -> Result<u8, ImportError> {
        self.space()?;
        self.byte()
    }

    /// Passes over white space and comments like `/* */`.
    fn space(&mut self) -> Result<(), ImportError> {
        loop {
            let chunk = self.buffered()?;
            let blank = chunk.iter().take_while(|byte| byte.is_ascii_whitespace()).count();
            let next = chunk.get(blank).copied();
            self.input.consume(blank);
            match next {
                Some(b'/') => {
                    self.input.consume(1);
                    self.comment()?;
                }
                Some(_) => return Ok(()),
                None if blank == 0 => return Ok(()),
                None => {}
            }
        }
    }

    /// Passes over a comment whose slash was read.
    fn comment(&mut self) -> Result<(), ImportError> {
        if self.byte()? != b'*' {
            return Err(damaged());
        }
        let mut after_star = false;
        loop {
            let byte = self.byte()?;
            if after_star && byte == b'/' {
                return Ok(());
            }
            after_star = byte == b'*';
        }
    }

    /// Passes over everything between two statements.
    fn gap(&mut self) -> Result<(), ImportError> {
        loop {
            self.space()?;
            match self.peek()? {
                Some(b';') => self.input.consume(1),
                Some(b'-' | b'#') => self.skip_line()?,
                _ => return Ok(()),
            }
        }
    }

    fn skip_line(&mut self) -> Result<(), ImportError> {
        loop {
            let chunk = self.buffered()?;
            let end = chunk.iter().position(|byte| *byte == b'\n');
            let length = end.map_or(chunk.len(), |place| place + 1);
            self.input.consume(length);
            if end.is_some() || length == 0 {
                return Ok(());
            }
        }
    }

    /// Triggers and procedures contain semicolons, so they are written between
    /// `DELIMITER ;;` and `DELIMITER ;`. The first word was read.
    fn skip_routine(&mut self) -> Result<(), ImportError> {
        let mut line = Vec::new();
        loop {
            line.clear();
            let length = self
                .input
                .read_until(b'\n', &mut line)
                .map_err(|error| ImportError::io(self.path, error))?;
            if length == 0 {
                return Err(cut_off());
            }
            if line.trim_ascii() == b"DELIMITER ;" {
                return Ok(());
            }
        }
    }

    /// Goes to the next of `stops` outside texts, names and comments, and
    /// reads it as well.
    fn skip_to(&mut self, stops: &[u8]) -> Result<u8, ImportError> {
        loop {
            let chunk = self.chunk()?;
            let place = chunk
                .iter()
                .position(|byte| matches!(byte, b'\'' | b'"' | b'`' | b'/') || stops.contains(byte));
            let Some(place) = place else {
                let length = chunk.len();
                self.input.consume(length);
                continue;
            };
            let found = chunk[place];
            self.input.consume(place + 1);
            match found {
                b'/' => {
                    if self.peek()? == Some(b'*') {
                        self.comment()?;
                    }
                }
                b'\'' | b'"' | b'`' => self.quoted(found, None)?,
                stop => return Ok(stop),
            }
        }
    }

    /// Reads a text or a name to its end. The opening quote was read.
    fn quoted(&mut self, quote: u8, mut out: Option<&mut Vec<u8>>) -> Result<(), ImportError> {
        // Names know no escapes, only doubled quotes.
        let escape = if quote == b'`' { quote } else { b'\\' };
        let limit = out.as_deref().map_or(0, |out| size_limit(out));
        loop {
            let chunk = self.chunk()?;
            let place = chunk.iter().position(|byte| *byte == quote || *byte == escape);
            let length = place.unwrap_or(chunk.len());
            if let Some(out) = out.as_deref_mut() {
                append(out, &chunk[..length], limit)?;
            }
            let Some(special) = chunk.get(length).copied() else {
                self.input.consume(length);
                continue;
            };
            self.input.consume(length + 1);
            let literal = if special == quote {
                if self.peek()? != Some(quote) {
                    return Ok(());
                }
                self.input.consume(1);
                quote
            } else {
                match self.byte()? {
                    b'0' => 0,
                    b'b' => 8,
                    b'n' => b'\n',
                    b'r' => b'\r',
                    b't' => b'\t',
                    b'Z' => 26,
                    other => other,
                }
            };
            if let Some(out) = out.as_deref_mut() {
                append(out, &[literal], limit)?;
            }
        }
    }

    /// A keyword in capitals, empty when something else follows.
    fn word(&mut self) -> Result<String, ImportError> {
        self.space()?;
        let mut word = String::new();
        while let Some(byte) = self.peek()?.filter(|byte| byte.is_ascii_alphanumeric() || *byte == b'_') {
            word.push(char::from(byte.to_ascii_uppercase()));
            self.input.consume(1);
        }
        Ok(word)
    }

    /// Reads all keywords in front of a name. Tells whether `TABLE` is one.
    fn keywords(&mut self) -> Result<bool, ImportError> {
        let mut has_table = false;
        loop {
            let word = self.word()?;
            if word.is_empty() {
                return Ok(has_table);
            }
            has_table |= word == "TABLE";
        }
    }

    fn name(&mut self) -> Result<String, ImportError> {
        if self.symbol()? != b'`' {
            return Err(damaged());
        }
        let mut name = Vec::new();
        self.quoted(b'`', Some(&mut name))?;
        Ok(String::from_utf8_lossy(&name).into_owned())
    }

    /// The columns of `CREATE TABLE`, to the closing parenthesis.
    fn columns(&mut self) -> Result<Vec<String>, ImportError> {
        if self.symbol()? != b'(' {
            return Err(damaged());
        }
        let mut columns = Vec::new();
        loop {
            self.space()?;
            // Keys and constraints begin with a keyword.
            if self.peek()? == Some(b'`') {
                columns.push(self.name()?);
            }
            let mut depth = 0_u32;
            loop {
                match self.skip_to(b"(),")? {
                    b'(' => depth += 1,
                    b')' if depth == 0 => return Ok(columns),
                    b')' => depth -= 1,
                    _ if depth == 0 => break,
                    _ => {}
                }
            }
        }
    }

    /// The columns an `INSERT` names, empty when it does not.
    fn listed_columns(&mut self) -> Result<Vec<String>, ImportError> {
        let mut columns = Vec::new();
        self.space()?;
        if self.peek()? != Some(b'(') {
            return Ok(columns);
        }
        self.input.consume(1);
        loop {
            columns.push(self.name()?);
            match self.symbol()? {
                b',' => {}
                b')' => return Ok(columns),
                _ => return Err(damaged()),
            }
        }
    }

    /// The rows after `VALUES`, to the end of the statement.
    fn rows(&mut self, layout: &Layout, cells: &mut Cells, visit: &mut Visit<'_>) -> Result<(), ImportError> {
        let Cells { bytes, ranges } = cells;
        loop {
            if self.symbol()? != b'(' {
                return Err(damaged());
            }
            bytes.clear();
            ranges.clear();
            loop {
                let range = self.value(bytes)?;
                ranges.push(range);
                bytes.push(0);
                match self.symbol()? {
                    b',' if ranges.len() < layout.width => {}
                    b')' if ranges.len() == layout.width => break,
                    b',' | b')' => {
                        let reason = format!("a row of `{}` does not fit its table", layout.table);
                        return Err(ImportError::Invalid(reason));
                    }
                    _ => return Err(damaged()),
                }
            }
            let repaired;
            let text = match std::str::from_utf8(bytes) {
                Ok(text) => text,
                Err(_) => {
                    repaired = repair(bytes, ranges);
                    repaired.as_str()
                }
            };
            let row = Row {
                columns: &layout.columns,
                text,
                cells: ranges,
            };
            visit(&layout.table, &row)?;
            match self.symbol()? {
                b',' => {}
                b';' => return Ok(()),
                _ => return Err(damaged()),
            }
        }
    }

    /// Appends one value and returns its place, `None` for NULL.
    fn value(&mut self, bytes: &mut Vec<u8>) -> Result<Option<Range<usize>>, ImportError> {
        let start = bytes.len();
        loop {
            self.space()?;
            self.bare(bytes)?;
            if self.peek()? == Some(b'\'') {
                self.input.consume(1);
                let prefix = bytes.get(start).map(u8::to_ascii_lowercase);
                bytes.truncate(start);
                self.quoted(b'\'', Some(&mut *bytes))?;
                match prefix {
                    // Without one, with a character set, or with N for the national one.
                    None | Some(b'_' | b'n') => {}
                    Some(b'x') => unhex(bytes, start)?,
                    Some(b'b') => read_bits(bytes, start)?,
                    Some(_) => return Err(damaged()),
                }
                break;
            }
            let bare = &bytes[start..];
            if bare.is_empty() {
                return Err(damaged());
            }
            if bare.eq_ignore_ascii_case(b"NULL") {
                bytes.truncate(start);
                return Ok(None);
            }
            if bare[0] != b'_' {
                if bare.starts_with(b"0x") {
                    bytes.drain(start..start + 2);
                    unhex(bytes, start)?;
                }
                break;
            }
            // A character set like `_binary`; its text comes next.
            bytes.truncate(start);
        }
        Ok(Some(start..bytes.len()))
    }

    /// Appends everything up to a quote, white space or the end of the value.
    fn bare(&mut self, bytes: &mut Vec<u8>) -> Result<(), ImportError> {
        let limit = size_limit(bytes);
        loop {
            let chunk = self.chunk()?;
            let end = chunk
                .iter()
                .position(|byte| matches!(byte, b',' | b')' | b'\'') || byte.is_ascii_whitespace());
            let length = end.unwrap_or(chunk.len());
            append(bytes, &chunk[..length], limit)?;
            self.input.consume(length);
            if end.is_some() {
                return Ok(());
            }
        }
    }
}

/// How long `bytes` may become with one more value.
fn size_limit(bytes: &[u8]) -> usize {
    (bytes.len() + MAX_VALUE_BYTES).min(MAX_ROW_BYTES)
}

fn append(bytes: &mut Vec<u8>, more: &[u8], limit: usize) -> Result<(), ImportError> {
    if bytes.len() + more.len() > limit {
        return Err(ImportError::Invalid("the SQL dump has a value that is too large".into()));
    }
    bytes.extend_from_slice(more);
    Ok(())
}

/// Turns the hexadecimal digits from `start` on into the bytes they mean.
fn unhex(bytes: &mut Vec<u8>, start: usize) -> Result<(), ImportError> {
    let decoded = hex::decode(&bytes[start..]).map_err(|_| damaged())?;
    bytes.truncate(start);
    bytes.extend_from_slice(&decoded);
    Ok(())
}

/// Turns the binary digits from `start` on into a decimal number.
fn read_bits(bytes: &mut Vec<u8>, start: usize) -> Result<(), ImportError> {
    let number = std::str::from_utf8(&bytes[start..])
        .ok()
        .and_then(|digits| u64::from_str_radix(digits, 2).ok())
        .ok_or_else(damaged)?;
    bytes.truncate(start);
    bytes.extend_from_slice(number.to_string().as_bytes());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const DUMP: &str = r#"/*M!999999\- enable the sandbox mode */ 
-- MariaDB dump; it's `not` a statement
--
/*!40101 SET NAMES UTF8MB4 */;
/*!40014 SET @OLD_UNIQUE_CHECKS=@@UNIQUE_CHECKS, UNIQUE_CHECKS=0 */;

DROP TABLE IF EXISTS `other`;
CREATE TABLE `other` (
  `id` int(11) NOT NULL COMMENT 'a, (b) `c`; it''s',
  PRIMARY KEY (`id`)
) ENGINE=InnoDB COMMENT='one; two';
LOCK TABLES `other` WRITE;
/*!40000 ALTER TABLE `other` DISABLE KEYS */;
INSERT INTO `other` VALUES
('it\'s; (1),\\'),
('
INSERT INTO `t` VALUES (9,\'x\',NULL);');
UNLOCK TABLES;
DELIMITER ;;
CREATE TRIGGER `later` AFTER INSERT ON `other` FOR EACH ROW BEGIN
INSERT INTO `t` VALUES (NEW.id, 'x', 1);
END ;;
DELIMITER ;
CREATE TABLE `t` (
  `id` int(11) NOT NULL AUTO_INCREMENT,
  `a` longtext CHARACTER SET utf8mb4 DEFAULT NULL CHECK (json_valid(`a`)),
  `b` decimal(6,1) DEFAULT NULL,
  `twice` int(11) GENERATED ALWAYS AS (`id` * 2, ')') VIRTUAL,
  PRIMARY KEY (`id`),
  UNIQUE KEY `pair` (`a`,`b`),
  CONSTRAINT `fk` FOREIGN KEY (`b`) REFERENCES `other` (`id`)
) ENGINE=InnoDB AUTO_INCREMENT=3 DEFAULT CHARSET=utf8mb4;
INSERT INTO `t` VALUES (1,'it\'s ''quoted'' \"x\" \\',-1.5,2),(2,'a);
INSERT INTO `t` VALUES (7,\'b\',0,0);',NULL,4);
INSERT INTO `t` VALUES
(3,'🎵 Żółw\0\r\n\t\Z\%','',6),
( 4 , '' , 1e3 , 8 );
INSERT IGNORE INTO `t` (`b`, `id`) VALUES (_binary 'raw',0x35),(b'101',6);
-- Dump completed on 2026-12-28 22:58:16"#;

    type Values = Vec<[Option<String>; 3]>;

    fn collect(sql: &[u8], buffer: usize) -> Result<(Values, HashSet<String>), ImportError> {
        let mut rows = Vec::new();
        let tables = scan(
            BufReader::with_capacity(buffer, sql),
            Path::new("db.sql"),
            &["t", "missing"],
            &mut |table, row| {
                assert_eq!(table, "t");
                assert!(row.has("twice") && !row.has("pair") && !row.has("PRIMARY"));
                rows.push(["id", "a", "b"].map(|column| row.text(column).map(str::to_owned)));
                Ok(())
            },
        )?;
        Ok((rows, tables))
    }

    #[test]
    fn reads_every_value_whatever_the_buffer_cuts() {
        let expected: Values = [
            [Some("1"), Some("it's 'quoted' \"x\" \\"), Some("-1.5")],
            [Some("2"), Some("a);\nINSERT INTO `t` VALUES (7,'b',0,0);"), None],
            [Some("3"), Some("🎵 Żółw\0\r\n\t\u{1a}%"), Some("")],
            [Some("4"), Some(""), Some("1e3")],
            [Some("5"), None, Some("raw")],
            [Some("6"), None, Some("5")],
        ]
        .map(|row| row.map(|value| value.map(str::to_owned)))
        .to_vec();
        for buffer in [1, 2, 3, 7, 64, BUFFER_BYTES] {
            let (rows, tables) = collect(DUMP.as_bytes(), buffer).unwrap();
            assert_eq!(rows, expected, "buffer of {buffer} bytes");
            assert_eq!(tables, HashSet::from(["other".to_owned(), "t".to_owned()]));
        }
    }

    #[test]
    fn refuses_a_dump_that_ends_within_a_statement() {
        let start = DUMP.find("INSERT INTO `t` VALUES (1").unwrap();
        let length = DUMP[start..].find("NULL,4);").unwrap() + "NULL,4)".len();
        for end in (start + 1..=start + length).filter(|end| DUMP.is_char_boundary(*end)) {
            let result = collect(&DUMP.as_bytes()[..end], 16);
            assert!(matches!(result, Err(ImportError::Invalid(_))), "cut after {:?}", &DUMP[start..end]);
        }
        // The last line is not needed.
        let end = DUMP.find("-- Dump completed").unwrap();
        assert_eq!(collect(&DUMP.as_bytes()[..end], 16).unwrap().0.len(), 6);
    }

    #[test]
    fn replaces_invalid_characters_in_their_value_only() {
        let sql = b"CREATE TABLE `t` (\n`id` int,\n`a` text,\n`b` text,\n`twice` int);\nINSERT INTO `t` VALUES (1,'x\xc5','\x82y',2);";
        let (rows, _) = collect(sql, 8).unwrap();
        let expected: Values = vec![[Some("1".into()), Some("x\u{fffd}".into()), Some("\u{fffd}y".into())]];
        assert_eq!(rows, expected);
    }

    #[test]
    fn refuses_values_and_rows_that_would_fill_the_memory() {
        // The length of the first value of a row of equal ones.
        let read = |columns: usize, bytes: usize| {
            let names: Vec<String> = (0..columns).map(|column| format!("`c{column}` longtext")).collect();
            let value = format!("'{}'", "x".repeat(bytes));
            let sql = format!(
                "CREATE TABLE `t` ({});\nINSERT INTO `t` VALUES ({});",
                names.join(","),
                vec![value; columns].join(",")
            );
            let mut length = None;
            let result = scan(sql.as_bytes(), Path::new("db.sql"), &["t"], &mut |_, row| {
                length = row.text("c0").map(str::len);
                Ok(())
            });
            result.map(|_| length)
        };
        assert_eq!(read(1, MAX_VALUE_BYTES).unwrap(), Some(MAX_VALUE_BYTES));
        assert!(matches!(read(1, MAX_VALUE_BYTES + 1), Err(ImportError::Invalid(_))));
        assert!(matches!(read(5, MAX_ROW_BYTES / 5 + 1), Err(ImportError::Invalid(_))));
    }

    #[test]
    fn reads_times_of_old_and_new_versions() {
        let sql = b"CREATE TABLE `t` (`new` datetime(6), `old` int, `none` int, `null` int);\n\
            INSERT INTO `t` VALUES ('2020-12-20 22:00:00.250000',1608501600,0,NULL);";
        scan(&sql[..], Path::new("db.sql"), &["t"], &mut |_, row| {
            assert_eq!(row.time("new").unwrap().timestamp_millis(), 1_608_501_600_250);
            assert_eq!(row.time("old").unwrap().timestamp(), 1_608_501_600);
            assert_eq!((row.time("none"), row.time("null")), (None, None));
            Ok(())
        })
        .unwrap();
    }
}
