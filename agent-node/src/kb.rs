//! The knowledge base: one file, fixed keys, reloaded when it changes.
//!
//! Ahmed maintains this file, not a programmer. So the format is a plain table with a fixed header
//! row, and the same rows are what an Excel or CSV export produces. That is deliberate: his product
//! list almost certainly already exists as a spreadsheet, and a format he cannot export to is a
//! format he will never fill in.
//!
//! Two rules hold on load. A malformed row stops the load and names the line, because a product
//! missing its price is worse than no product at all. And the version is the content's own hash, so
//! every draft can say exactly which file produced it without anyone remembering to bump a number.

use std::collections::BTreeMap;
use std::path::Path;

use calamine::{open_workbook_auto, Data, Reader};
use sha2::{Digest, Sha256};

/// The columns, in the order the file must have them.
pub const COLUMNS: [&str; 8] = [
    "code",
    "name",
    "price",
    "sizes",
    "colours",
    "availability",
    "delivery",
    "notes",
];

/// One product row, as Ahmed wrote it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub code: String,
    pub name: String,
    pub price: String,
    pub sizes: String,
    pub colours: String,
    pub availability: String,
    pub delivery: String,
    pub notes: String,
}

impl Row {
    /// Everything about the row, for the number check and for token matching.
    pub fn all_text(&self) -> String {
        format!(
            "{} {} {} {} {} {} {} {}",
            self.code,
            self.name,
            self.price,
            self.sizes,
            self.colours,
            self.availability,
            self.delivery,
            self.notes
        )
    }
}

/// A loaded knowledge base.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Kb {
    pub rows: Vec<Row>,
    /// First twelve characters of the content hash. Recorded on every draft.
    pub version: String,
}

/// Why a load failed. Every variant names the line, because a silent skip is how a shop ends up
/// with a product that has no price.
#[derive(Debug, thiserror::Error)]
pub enum KbError {
    #[error("could not read the knowledge base at {path}: {source}")]
    Read {
        path: String,
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },
    #[error("line {line}: {problem}")]
    Row { line: usize, problem: String },
    #[error("the header row must start with {expected}, found {found}")]
    Header { expected: String, found: String },
    #[error("the knowledge base has no rows")]
    Empty,
}

impl Kb {
    /// Load from a path: `.xlsx`/`.xls` through the spreadsheet reader, everything else as CSV.
    pub fn load(path: &Path) -> Result<Self, KbError> {
        let extension = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let text = if extension == "xlsx" || extension == "xls" {
            read_spreadsheet(path)?
        } else {
            std::fs::read_to_string(path).map_err(|source| KbError::Read {
                path: path.display().to_string(),
                source: Box::new(source),
            })?
        };
        Self::from_csv(&text)
    }

    /// Load from CSV text. The first line is the header.
    pub fn from_csv(text: &str) -> Result<Self, KbError> {
        let mut lines = text.lines().enumerate();
        let header = loop {
            match lines.next() {
                Some((_, line)) if line.trim().is_empty() => continue,
                Some((number, line)) => break (number + 1, line),
                None => return Err(KbError::Empty),
            }
        };
        let found: Vec<String> = header
            .1
            .split(',')
            .map(|cell| cell.trim().trim_start_matches('\u{feff}').to_lowercase())
            .collect();
        if found.is_empty() || found[0] != COLUMNS[0] {
            return Err(KbError::Header {
                expected: COLUMNS.join(","),
                found: header.1.trim().to_owned(),
            });
        }
        for column in COLUMNS {
            if !found.iter().any(|cell| cell == column) {
                return Err(KbError::Row {
                    line: header.0,
                    problem: format!("the header is missing the {column} column"),
                });
            }
        }

        let mut rows = Vec::new();
        for (index, line) in lines {
            if line.trim().is_empty() {
                continue;
            }
            let cells = split_csv(line);
            let line_number = index + 1;
            let get = |column: &str| -> String {
                let position = found.iter().position(|cell| cell == column);
                position
                    .and_then(|at| cells.get(at))
                    .map(|cell| cell.trim().to_owned())
                    .unwrap_or_default()
            };
            let row = Row {
                code: get("code"),
                name: get("name"),
                price: get("price"),
                sizes: get("sizes"),
                colours: get("colours"),
                availability: get("availability"),
                delivery: get("delivery"),
                notes: get("notes"),
            };
            // The two columns a reply cannot do without. A row without a price is worse than no
            // row: the model would be free to invent one.
            if row.code.is_empty() {
                return Err(KbError::Row {
                    line: line_number,
                    problem: "code is empty".to_owned(),
                });
            }
            if row.name.is_empty() {
                return Err(KbError::Row {
                    line: line_number,
                    problem: format!("{} has no name", row.code),
                });
            }
            let digits: String = crate::validate::normalise_digits(&row.price)
                .chars()
                .filter(|c| c.is_ascii_digit())
                .collect();
            if digits.is_empty() {
                return Err(KbError::Row {
                    line: line_number,
                    problem: format!("{} has no price", row.code),
                });
            }
            rows.push(row);
        }
        if rows.is_empty() {
            return Err(KbError::Empty);
        }
        let version = content_version(&rows);
        Ok(Self { rows, version })
    }

    /// The version of this content: the first twelve characters of its SHA-256.
    pub fn version(&self) -> &str {
        &self.version
    }

    /// Numbers this KB can support, for the draft's number check.
    pub fn knows_number(&self, digits: &str) -> bool {
        let wanted: String = digits.chars().filter(|c| c.is_ascii_digit()).collect();
        if wanted.is_empty() {
            return true;
        }
        self.rows.iter().any(|row| {
            crate::validate::normalise_digits(&row.all_text())
                .split(|c: char| !c.is_ascii_digit())
                .any(|run| run == wanted)
        })
    }

    /// The rows a message is about, best first, with how clearly the best one won.
    ///
    /// No embeddings: a showroom has tens to a few hundred products, and vector search over that
    /// adds unpredictability without adding recall. Exact code, then exact name, then token overlap.
    pub fn retrieve(&self, message: &str) -> Retrieval {
        let normalised = crate::validate::normalise_digits(message).to_lowercase();
        let tokens: Vec<String> = normalised
            .split(|c: char| !c.is_alphanumeric())
            .filter(|token| token.chars().count() > 1)
            .map(str::to_owned)
            .collect();

        let mut scored: Vec<(usize, &Row)> = self
            .rows
            .iter()
            .map(|row| (score(row, &normalised, &tokens), row))
            .filter(|(score, _)| *score > 0)
            .collect();
        scored.sort_by_key(|(score, _)| std::cmp::Reverse(*score));

        let best = scored.first().map(|(score, row)| ((*row).clone(), *score));
        let second = scored.get(1).map(|(score, _)| *score);
        let clear = match (best.as_ref(), second) {
            (None, _) => false,
            // A single match, or one that scores at least twice the runner-up, is clear enough to
            // answer from. Anything closer is a question for a person: two similar sofas is exactly
            // the case where guessing puts a wrong price in front of a customer.
            (Some((_, top)), None) => *top >= 2,
            (Some((_, top)), Some(runner)) => *top >= 2 && *top >= runner.saturating_mul(2),
        };
        Retrieval {
            rows: scored
                .iter()
                .take(3)
                .map(|(score, row)| ((*row).clone(), *score))
                .collect(),
            clear,
        }
    }

    /// The prompt module's view of this KB, built from every row.
    ///
    /// The number check runs against this, and the prompt's knowledge block is built from the
    /// matched rows only, so a draft can only quote what retrieval gave it.
    pub fn as_prompt_kb(&self) -> crate::prompt::KnowledgeBase {
        crate::prompt::KnowledgeBase {
            products: self
                .rows
                .iter()
                .map(|row| crate::prompt::Product {
                    name: format!("{} {}", row.code, row.name),
                    price: row.price.clone(),
                    facts: [&row.sizes, &row.colours, &row.availability, &row.delivery]
                        .iter()
                        .filter(|value| !value.is_empty())
                        .map(|value| (*value).clone())
                        .collect(),
                })
                .collect(),
            general: Vec::new(),
            version: self.version.clone(),
        }
    }

    /// Rows by their exact code, for a message that names one.
    pub fn by_code(&self, code: &str) -> Option<&Row> {
        let wanted = code.trim().to_lowercase();
        self.rows
            .iter()
            .find(|row| row.code.to_lowercase() == wanted)
    }

    /// The prompt's knowledge block, built from the rows a message is about.
    pub fn prompt_block(&self, rows: &[Row]) -> String {
        let mut out = String::new();
        for row in rows {
            out.push_str(&format!(
                "- [{}] {} — {} جنيه",
                row.code, row.name, row.price
            ));
            let mut extra = Vec::new();
            for (label, value) in [
                ("مقاسات", &row.sizes),
                ("ألوان", &row.colours),
                ("متاح", &row.availability),
                ("تسليم", &row.delivery),
                ("ملاحظات", &row.notes),
            ] {
                if !value.is_empty() {
                    extra.push(format!("{label}: {value}"));
                }
            }
            if !extra.is_empty() {
                out.push_str(&format!(" ({})", extra.join("، ")));
            }
            out.push('\n');
        }
        out
    }
}

/// What a message matched, and whether the match is clear enough to answer from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Retrieval {
    /// Up to three rows, best first, with their scores.
    pub rows: Vec<(Row, usize)>,
    /// True when one row is clearly the answer. False means escalate.
    pub clear: bool,
}

fn score(row: &Row, normalised_message: &str, tokens: &[String]) -> usize {
    let code = row.code.to_lowercase();
    if !code.is_empty() && normalised_message.contains(&code) {
        // A code the customer typed is the strongest signal there is.
        return 100;
    }
    let name = crate::validate::normalise_digits(&row.name).to_lowercase();
    if !name.is_empty() && normalised_message.contains(&name) {
        return 50;
    }
    let mut score = 0;
    for token in tokens {
        if name.contains(token.as_str()) {
            score += 2;
        } else if crate::validate::normalise_digits(&row.all_text())
            .to_lowercase()
            .contains(token.as_str())
        {
            score += 1;
        }
    }
    score
}

fn content_version(rows: &[Row]) -> String {
    let mut hasher = Sha256::new();
    for row in rows {
        hasher.update(row.all_text().as_bytes());
        hasher.update(b"\n");
    }
    let digest = hasher.finalize();
    digest
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>()[..12]
        .to_owned()
}

/// Read a spreadsheet into CSV text, so the loader has one path for both formats.
fn read_spreadsheet(path: &Path) -> Result<String, KbError> {
    let mut workbook = open_workbook_auto(path).map_err(|source| KbError::Read {
        path: path.display().to_string(),
        source: Box::new(source),
    })?;
    let sheet_name = workbook
        .sheet_names()
        .first()
        .cloned()
        .ok_or_else(|| KbError::Read {
            path: path.display().to_string(),
            source: "the workbook has no sheets".into(),
        })?;
    let range = workbook
        .worksheet_range(&sheet_name)
        .map_err(|source| KbError::Read {
            path: path.display().to_string(),
            source: Box::new(source),
        })?;
    let mut out = String::new();
    for row in range.rows() {
        let cells: Vec<String> = row.iter().map(cell_text).collect();
        out.push_str(&cells.join(","));
        out.push('\n');
    }
    Ok(out)
}

fn cell_text(cell: &Data) -> String {
    let text = match cell {
        Data::Empty => String::new(),
        Data::String(value) => value.clone(),
        Data::Float(value) => {
            if value.fract() == 0.0 {
                format!("{}", *value as i64)
            } else {
                value.to_string()
            }
        }
        Data::Int(value) => value.to_string(),
        Data::Bool(value) => value.to_string(),
        Data::DateTime(value) => value.to_string(),
        Data::DateTimeIso(value) => value.clone(),
        Data::DurationIso(value) => value.clone(),
        Data::Error(value) => format!("{value:?}"),
    };
    // A comma inside a cell would split it into two columns.
    text.replace(',', " ")
}

/// Split one CSV line, honouring double quotes.
fn split_csv(line: &str) -> Vec<String> {
    let mut cells = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                current.push('"');
                chars.next();
            }
            '"' => quoted = !quoted,
            ',' if !quoted => {
                cells.push(current.clone());
                current.clear();
            }
            other => current.push(other),
        }
    }
    cells.push(current);
    cells
}

/// Reload a KB only when its file has changed, so the run loop can call this every cycle.
pub struct KbWatcher {
    path: std::path::PathBuf,
    loaded: Option<(std::time::SystemTime, u64, Kb)>,
}

impl KbWatcher {
    pub fn new(path: impl Into<std::path::PathBuf>) -> Self {
        Self {
            path: path.into(),
            loaded: None,
        }
    }

    /// The current KB, reloaded if the file changed. An error keeps the previous KB in place, so a
    /// half-saved spreadsheet does not take the agent offline.
    pub fn current(&mut self) -> Result<&Kb, KbError> {
        let meta = std::fs::metadata(&self.path).map_err(|source| KbError::Read {
            path: self.path.display().to_string(),
            source: Box::new(source),
        })?;
        let modified = meta.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH);
        let size = meta.len();
        let stale = match &self.loaded {
            Some((at, len, _)) => *at != modified || *len != size,
            None => true,
        };
        if stale {
            let kb = Kb::load(&self.path)?;
            self.loaded = Some((modified, size, kb));
        }
        Ok(&self.loaded.as_ref().expect("just loaded").2)
    }
}

/// Column positions by name, for callers that build rows from a spreadsheet header.
pub fn column_map(header: &str) -> BTreeMap<String, usize> {
    header
        .split(',')
        .enumerate()
        .map(|(index, cell)| (cell.trim().to_lowercase(), index))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const CSV: &str = "code,name,price,sizes,colours,availability,delivery,notes\n\
K-100,كنبة ثلاثية,47000,200x90,رمادي وأزرق,متاح,5 أيام,\n\
K-200,كرسي سفرة,1200,,أسود,متاح,3 أيام,يباع بالطقم\n";

    #[test]
    fn a_good_file_loads_with_a_content_hash_version() {
        let kb = Kb::from_csv(CSV).expect("loads");
        assert_eq!(kb.rows.len(), 2);
        assert_eq!(kb.version().len(), 12);
        assert!(kb.version().chars().all(|c| c.is_ascii_hexdigit()));
        // Same content, same version: nobody has to remember to bump a number.
        assert_eq!(Kb::from_csv(CSV).unwrap().version(), kb.version());
    }

    #[test]
    fn a_row_without_a_price_stops_the_load_and_names_the_line() {
        let broken = "code,name,price,sizes,colours,availability,delivery,notes\n\
K-100,كنبة ثلاثية,,,,متاح,5 أيام,\n";
        let error = Kb::from_csv(broken).expect_err("must fail");
        match error {
            KbError::Row { line, problem } => {
                assert_eq!(line, 2);
                assert!(problem.contains("no price"), "{problem}");
            }
            other => panic!("wrong error: {other:?}"),
        }
    }

    #[test]
    fn a_row_without_a_code_or_name_stops_the_load() {
        assert!(Kb::from_csv(
            "code,name,price,sizes,colours,availability,delivery,notes\n,كنبة,47000,,,,,\n"
        )
        .is_err());
        assert!(Kb::from_csv(
            "code,name,price,sizes,colours,availability,delivery,notes\nK-1,,47000,,,,,\n"
        )
        .is_err());
    }

    #[test]
    fn a_wrong_header_is_named_not_guessed() {
        let error = Kb::from_csv("sku,title,price\nK-1,sofa,100\n").expect_err("must fail");
        assert!(matches!(error, KbError::Header { .. }));
    }

    #[test]
    fn a_code_the_customer_typed_wins() {
        let kb = Kb::from_csv(CSV).unwrap();
        let found = kb.retrieve("عايز K-200 بكام؟");
        assert!(found.clear);
        assert_eq!(found.rows[0].0.code, "K-200");
    }

    #[test]
    fn a_name_match_is_clear_when_nothing_else_is_close() {
        let kb = Kb::from_csv(CSV).unwrap();
        let found = kb.retrieve("كنبة ثلاثية كام؟");
        assert!(found.clear);
        assert_eq!(found.rows[0].0.code, "K-100");
    }

    #[test]
    fn two_similar_products_are_not_clear() {
        // Two sofas and a vague question: the agent must not pick one and quote its price.
        let csv = "code,name,price,sizes,colours,availability,delivery,notes\n\
K-1,كنبة ثلاثية رمادي,47000,,,,,\n\
K-2,كنبة ثلاثية أزرق,49000,,,,,\n";
        let kb = Kb::from_csv(csv).unwrap();
        let found = kb.retrieve("كنبة ثلاثية");
        assert!(!found.clear, "two close matches must escalate");
    }

    #[test]
    fn an_unknown_question_matches_nothing() {
        let kb = Kb::from_csv(CSV).unwrap();
        let found = kb.retrieve("هل عندكم نجف؟");
        assert!(found.rows.is_empty());
        assert!(!found.clear);
    }

    #[test]
    fn the_kb_knows_only_the_numbers_in_it() {
        let kb = Kb::from_csv(CSV).unwrap();
        assert!(kb.knows_number("47000"));
        assert!(kb.knows_number("1200"));
        assert!(!kb.knows_number("57000"));
    }

    #[test]
    fn the_prompt_block_carries_the_matched_rows_only() {
        let kb = Kb::from_csv(CSV).unwrap();
        let row = kb.by_code("k-100").expect("case insensitive code lookup");
        let block = kb.prompt_block(std::slice::from_ref(row));
        assert!(block.contains("K-100"));
        assert!(block.contains("47000"));
        assert!(!block.contains("K-200"));
    }

    #[test]
    fn a_quoted_cell_with_a_comma_does_not_split() {
        let csv = "code,name,price,sizes,colours,availability,delivery,notes\n\
K-1,\"كنبة, كبيرة\",47000,,,,,\n";
        let kb = Kb::from_csv(csv).unwrap();
        assert_eq!(kb.rows[0].name, "كنبة, كبيرة");
    }
}
