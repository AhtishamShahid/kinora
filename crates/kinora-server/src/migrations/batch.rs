//! SQLite "move and copy" table rebuilds, reproducing alembic's batch mode.
//!
//! Alembic cannot `ALTER` most things on SQLite, so `op.batch_alter_table`
//! reflects the live table with SQLAlchemy, applies the requested operations
//! to that in-memory `Table`, and then runs
//!
//! ```sql
//! CREATE TABLE _alembic_tmp_<t> (...);          -- rendered by SQLAlchemy
//! INSERT INTO _alembic_tmp_<t> (...) SELECT ... FROM <t>;
//! DROP TABLE <t>;
//! ALTER TABLE _alembic_tmp_<t> RENAME TO <t>;   -- SQLite rewrites to CREATE TABLE "<t>"
//! CREATE INDEX ...;                             -- reflected indexes, then new ones
//! ```
//!
//! The `CREATE TABLE` text therefore depends on what reflection sees, not on
//! what the migration script says. This module ports the parts of SQLAlchemy's
//! SQLite reflection (`dialects/sqlite/base.py`: type affinity, defaults,
//! primary key, foreign keys, unique and CHECK constraints, indexes) and DDL
//! rendering that a rebuild depends on, so the resulting `sqlite_master.sql`
//! is byte-for-byte what the old stack produces, including its lossy corners
//! (unnamed CHECK constraints and expression indexes are dropped, inline
//! foreign keys lose their `ON DELETE` clause, `DEFAULT 10` becomes
//! `DEFAULT (10)`, `VARCHAR (64)` becomes `TEXT(64)`, ...).
//!
//! One thing cannot be reproduced: SQLAlchemy keeps a table's constraints in
//! a Python `set`, so when a rebuilt table has two or more *reflected* named
//! constraints (or two or more unnamed non-primary-key ones) their order in
//! the new `CREATE TABLE` varies from run to run in the old stack itself. We
//! use reflection order (foreign keys, unique, check). Tables created by the
//! alembic chain never hit this.

use std::sync::LazyLock;

use anyhow::{Context, Result, bail};
use regex::Regex;
use sqlx::{Executor, Row, SqliteConnection};

/// SQLAlchemy's `_type_affinity` classes, as far as `cast_for_batch_migrate`
/// needs them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Affinity {
    String,
    Json,
    Other,
}

/// A rendered column type.
#[derive(Clone, Debug)]
pub(super) struct ColumnType {
    pub sql: String,
    pub affinity: Affinity,
}

impl ColumnType {
    /// `sqlmodel.sql.sqltypes.AutoString()` / `sa.String()`.
    pub fn varchar() -> Self {
        Self { sql: "VARCHAR".into(), affinity: Affinity::String }
    }
}

#[derive(Clone, Debug)]
struct Column {
    name: String,
    ty: ColumnType,
    nullable: bool,
    default: Option<String>,
    /// SELECT expression feeding the column; `None` for added columns.
    transfer: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ForeignKey {
    pub name: Option<String>,
    pub columns: Vec<String>,
    pub referred_table: String,
    pub referred_columns: Vec<String>,
    pub ondelete: Option<String>,
    pub onupdate: Option<String>,
    pub deferrable: Option<bool>,
    pub initially: Option<String>,
}

impl ForeignKey {
    /// `batch_op.create_foreign_key(name, referent, [col], [ref_col], ondelete=...)`.
    pub fn named(name: &str, column: &str, referred_table: &str, referred_column: &str, ondelete: &str) -> Self {
        Self {
            name: Some(name.into()),
            columns: vec![column.into()],
            referred_table: referred_table.into(),
            referred_columns: vec![referred_column.into()],
            ondelete: Some(ondelete.into()),
            onupdate: None,
            deferrable: None,
            initially: None,
        }
    }
}

#[derive(Clone, Debug)]
enum Constraint {
    PrimaryKey { name: Option<String>, columns: Vec<String> },
    Foreign(ForeignKey),
    Unique { name: Option<String>, columns: Vec<String> },
    Check { name: Option<String>, sql: String },
}

impl Constraint {
    fn name(&self) -> Option<&str> {
        match self {
            Constraint::PrimaryKey { name, .. } | Constraint::Unique { name, .. } | Constraint::Check { name, .. } => {
                name.as_deref()
            }
            Constraint::Foreign(fk) => fk.name.as_deref(),
        }
    }

    /// Columns the constraint needs (CHECK constraints have no column list).
    fn columns(&self) -> &[String] {
        match self {
            Constraint::PrimaryKey { columns, .. } | Constraint::Unique { columns, .. } => columns,
            Constraint::Foreign(fk) => &fk.columns,
            Constraint::Check { .. } => &[],
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct Index {
    pub name: String,
    pub unique: bool,
    pub columns: Vec<String>,
}

/// A new column for `add_column`.
#[derive(Clone, Debug)]
pub(super) struct NewColumn {
    pub name: String,
    pub ty: ColumnType,
    pub nullable: bool,
    /// Rendered server default (`'standard'`, `0`, ...).
    pub default: Option<String>,
}

impl NewColumn {
    pub fn nullable(name: &str, ty: &str, affinity: Affinity) -> Self {
        Self { name: name.into(), ty: ColumnType { sql: ty.into(), affinity }, nullable: true, default: None }
    }

    /// Column spec as SQLAlchemy renders it in `ADD COLUMN` / `CREATE TABLE`.
    fn spec(&self) -> String {
        column_spec(&self.name, &self.ty.sql, self.default.as_deref(), self.nullable)
    }
}

#[derive(Clone, Debug)]
enum Op {
    AddColumn(NewColumn),
    AlterColumn { name: String, nullable: Option<bool>, ty: Option<ColumnType> },
    DropColumn(String),
    AddForeignKey(ForeignKey),
    DropConstraint(String),
    CreateIndex(Index),
    DropIndex(String),
}

/// `with op.batch_alter_table(table, recreate=...) as batch_op:`
pub(super) struct Batch {
    table: String,
    recreate_always: bool,
    ops: Vec<Op>,
}

impl Batch {
    /// `recreate="auto"` (the default): rebuild unless only columns/indexes are added.
    pub fn auto(table: &str) -> Self {
        Self { table: table.into(), recreate_always: false, ops: Vec::new() }
    }

    /// `recreate="always"`.
    pub fn always(table: &str) -> Self {
        Self { table: table.into(), recreate_always: true, ops: Vec::new() }
    }

    pub fn add_column(&mut self, column: NewColumn) {
        self.ops.push(Op::AddColumn(column));
    }

    pub fn alter_nullable(&mut self, column: &str, nullable: bool) {
        self.ops.push(Op::AlterColumn { name: column.into(), nullable: Some(nullable), ty: None });
    }

    pub fn alter_type(&mut self, column: &str, ty: ColumnType, nullable: bool) {
        self.ops.push(Op::AlterColumn { name: column.into(), nullable: Some(nullable), ty: Some(ty) });
    }

    pub fn drop_column(&mut self, column: &str) {
        self.ops.push(Op::DropColumn(column.into()));
    }

    pub fn create_foreign_key(&mut self, fk: ForeignKey) {
        self.ops.push(Op::AddForeignKey(fk));
    }

    pub fn drop_constraint(&mut self, name: &str) {
        self.ops.push(Op::DropConstraint(name.into()));
    }

    pub fn create_index(&mut self, name: &str, columns: &[&str]) {
        self.ops.push(Op::CreateIndex(Index {
            name: name.into(),
            unique: false,
            columns: columns.iter().map(|c| (*c).to_string()).collect(),
        }));
    }

    pub fn drop_index(&mut self, name: &str) {
        self.ops.push(Op::DropIndex(name.into()));
    }

    /// `SQLiteImpl.requires_recreate_in_batch`: anything but plain
    /// `add_column` (with a literal default) and index changes forces a
    /// rebuild. The defaults we add are literals, never SQL expressions.
    fn should_recreate(&self) -> bool {
        self.recreate_always
            || self.ops.iter().any(|op| !matches!(op, Op::AddColumn(_) | Op::CreateIndex(_) | Op::DropIndex(_)))
    }

    /// Leave the `with` block.
    pub async fn flush(self, conn: &mut SqliteConnection) -> Result<()> {
        if !self.should_recreate() {
            for op in &self.ops {
                let sql = match op {
                    Op::AddColumn(c) => format!("ALTER TABLE {} ADD COLUMN {}", quote(&self.table), c.spec()),
                    Op::CreateIndex(i) => create_index_sql(&self.table, i),
                    Op::DropIndex(name) => format!("DROP INDEX {}", quote(name)),
                    _ => unreachable!("should_recreate covers every other operation"),
                };
                conn.execute(sql.as_str()).await.with_context(|| sql.clone())?;
            }
            return Ok(());
        }
        let table = reflect(conn, &self.table).await?;
        rebuild(conn, table, self.ops).await.with_context(|| format!("rebuilding table {}", self.table))
    }
}

/// Everything batch mode keeps from a reflected table (`ApplyBatchImpl`
/// state), plus the indexes the batch creates.
struct Reflected {
    name: String,
    columns: Vec<Column>,
    /// Constraints in `ApplyBatchImpl` order: `named` then `unnamed`.
    named: Vec<Constraint>,
    unnamed: Vec<Constraint>,
    indexes: Vec<Index>,
    new_indexes: Vec<Index>,
}

impl Reflected {
    /// `ApplyBatchImpl.<op>`.
    fn apply(&mut self, op: Op) -> Result<()> {
        let name = &self.name;
        match op {
            Op::AddColumn(c) => {
                self.columns.push(Column {
                    name: c.name,
                    ty: c.ty,
                    nullable: c.nullable,
                    default: c.default,
                    transfer: None,
                });
            }
            Op::AlterColumn { name: col, nullable, ty } => {
                let Some(existing) = self.columns.iter_mut().find(|c| c.name == col) else {
                    bail!("no column {col} in {name}");
                };
                if let Some(ty) = ty {
                    // SQLiteImpl.cast_for_batch_migrate
                    if existing.ty.affinity != ty.affinity
                        && ty.affinity != Affinity::Json
                        && let Some(expr) = &existing.transfer
                    {
                        existing.transfer = Some(format!("CAST({expr} AS {})", ty.sql));
                    }
                    existing.ty = ty;
                }
                if let Some(nullable) = nullable {
                    existing.nullable = nullable;
                }
            }
            Op::DropColumn(col) => {
                let before = self.columns.len();
                self.columns.retain(|c| c.name != col);
                if self.columns.len() == before {
                    bail!("no column {col} in {name}");
                }
                for constraint in self.named.iter_mut().chain(&mut self.unnamed) {
                    if let Constraint::PrimaryKey { columns, .. } = constraint {
                        columns.retain(|c| *c != col);
                    }
                }
            }
            Op::AddForeignKey(fk) => {
                let key = fk.name.clone();
                match self.named.iter_mut().find(|c| c.name() == key.as_deref()) {
                    // dict assignment keeps the original position
                    Some(slot) => *slot = Constraint::Foreign(fk),
                    None => self.named.push(Constraint::Foreign(fk)),
                }
            }
            Op::DropConstraint(constraint) => {
                let Some(pos) = self.named.iter().position(|c| c.name() == Some(constraint.as_str())) else {
                    bail!("No such constraint: '{constraint}'");
                };
                self.named.remove(pos);
            }
            Op::CreateIndex(index) => {
                self.new_indexes.retain(|i| i.name != index.name);
                self.new_indexes.push(index);
            }
            Op::DropIndex(index) => {
                let Some(pos) = self.indexes.iter().position(|i| i.name == index) else {
                    bail!("No such index: '{index}'");
                };
                self.indexes.remove(pos);
            }
        }
        Ok(())
    }

    fn has_column(&self, name: &str) -> bool {
        self.columns.iter().any(|c| c.name == name)
    }

    /// `CREATE TABLE <temp>` as SQLAlchemy renders the new table: columns,
    /// the primary key, then named and unnamed constraints whose columns all
    /// survived.
    fn create_table_sql(&self, temp: &str) -> String {
        let mut elements: Vec<String> = self
            .columns
            .iter()
            .map(|c| column_spec(&c.name, &c.ty.sql, c.default.as_deref(), c.nullable))
            .collect();
        let pk = self.named.iter().chain(&self.unnamed).find(|c| matches!(c, Constraint::PrimaryKey { .. }));
        if let Some(pk) = pk
            && !pk.columns().is_empty()
            && pk.columns().iter().all(|c| self.has_column(c))
        {
            elements.push(render_constraint(pk));
        }
        for constraint in self.named.iter().chain(&self.unnamed) {
            if matches!(constraint, Constraint::PrimaryKey { .. })
                || !constraint.columns().iter().all(|c| self.has_column(c))
            {
                continue;
            }
            elements.push(render_constraint(constraint));
        }
        format!("CREATE TABLE {} (\n\t{}\n)", quote(temp), elements.join(", \n\t"))
    }
}

async fn rebuild(conn: &mut SqliteConnection, mut table: Reflected, ops: Vec<Op>) -> Result<()> {
    for op in ops {
        table.apply(op)?;
    }
    let name = table.name.clone();
    let temp: String = format!("_alembic_tmp_{name}").chars().take(50).collect();
    let (targets, sources): (Vec<String>, Vec<String>) = table
        .columns
        .iter()
        .filter_map(|c| c.transfer.as_ref().map(|expr| (quote(&c.name), expr.clone())))
        .unzip();
    let mut statements = vec![
        table.create_table_sql(&temp),
        format!(
            "INSERT INTO {} ({}) SELECT {} \nFROM {}",
            quote(&temp),
            targets.join(", "),
            sources.join(", "),
            quote(&name)
        ),
        format!("DROP TABLE {}", quote(&name)),
        format!("ALTER TABLE {} RENAME TO {}", quote(&temp), quote(&name)),
    ];
    for index in table.indexes.iter().chain(&table.new_indexes) {
        if let Some(missing) = index.columns.iter().find(|c| !table.has_column(c)) {
            bail!("index {} refers to column {missing}, which no longer exists", index.name);
        }
        statements.push(create_index_sql(&name, index));
    }
    for sql in statements {
        conn.execute(sql.as_str()).await.with_context(|| sql.clone())?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// rendering (SQLAlchemy's SQLiteDDLCompiler / IdentifierPreparer)

const RESERVED: &[&str] = &[
    "add", "after", "all", "alter", "analyze", "and", "as", "asc", "attach", "autoincrement", "before", "begin",
    "between", "by", "cascade", "case", "cast", "check", "collate", "column", "commit", "conflict", "constraint",
    "create", "cross", "current_date", "current_time", "current_timestamp", "database", "default", "deferrable",
    "deferred", "delete", "desc", "detach", "distinct", "drop", "each", "else", "end", "escape", "except",
    "exclusive", "exists", "explain", "fail", "false", "for", "foreign", "from", "full", "glob", "group", "having",
    "if", "ignore", "immediate", "in", "index", "indexed", "initially", "inner", "insert", "instead", "intersect",
    "into", "is", "isnull", "join", "key", "left", "like", "limit", "match", "natural", "not", "notnull", "null",
    "of", "offset", "on", "or", "order", "outer", "plan", "pragma", "primary", "query", "raise", "references",
    "reindex", "rename", "replace", "restrict", "right", "rollback", "row", "select", "set", "table", "temp",
    "temporary", "then", "to", "transaction", "trigger", "true", "union", "unique", "update", "using", "vacuum",
    "values", "view", "virtual", "when", "where",
];

/// `IdentifierPreparer.quote`: quote only when SQLAlchemy would.
pub(super) fn quote(name: &str) -> String {
    let lower = name.to_lowercase();
    let needs = RESERVED.contains(&lower.as_str())
        || name.starts_with(|c: char| c.is_ascii_digit() || c == '$')
        || name.is_empty()
        || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
        || lower != name;
    if needs { format!("\"{}\"", name.replace('"', "\"\"")) } else { name.to_string() }
}

fn join_quoted(names: &[String]) -> String {
    names.iter().map(|n| quote(n)).collect::<Vec<_>>().join(", ")
}

fn constraint_prefix(name: Option<&str>) -> String {
    name.map(|n| format!("CONSTRAINT {} ", quote(n))).unwrap_or_default()
}

fn column_spec(name: &str, ty: &str, default: Option<&str>, nullable: bool) -> String {
    let mut spec = format!("{} {ty}", quote(name));
    if let Some(default) = default {
        spec.push_str(" DEFAULT ");
        spec.push_str(default);
    }
    if !nullable {
        spec.push_str(" NOT NULL");
    }
    spec
}

fn render_constraint(constraint: &Constraint) -> String {
    match constraint {
        Constraint::PrimaryKey { name, columns } => {
            format!("{}PRIMARY KEY ({})", constraint_prefix(name.as_deref()), join_quoted(columns))
        }
        Constraint::Unique { name, columns } => {
            format!("{}UNIQUE ({})", constraint_prefix(name.as_deref()), join_quoted(columns))
        }
        Constraint::Check { name, sql } => format!("{}CHECK ({sql})", constraint_prefix(name.as_deref())),
        Constraint::Foreign(fk) => {
            let mut s = format!(
                "{}FOREIGN KEY({}) REFERENCES {} ({})",
                constraint_prefix(fk.name.as_deref()),
                join_quoted(&fk.columns),
                quote(&fk.referred_table),
                join_quoted(&fk.referred_columns)
            );
            if let Some(ondelete) = &fk.ondelete {
                s.push_str(" ON DELETE ");
                s.push_str(ondelete);
            }
            if let Some(onupdate) = &fk.onupdate {
                s.push_str(" ON UPDATE ");
                s.push_str(onupdate);
            }
            match fk.deferrable {
                Some(true) => s.push_str(" DEFERRABLE"),
                Some(false) => s.push_str(" NOT DEFERRABLE"),
                None => {}
            }
            if let Some(initially) = &fk.initially {
                s.push_str(" INITIALLY ");
                s.push_str(initially);
            }
            s
        }
    }
}

pub(super) fn create_index_sql(table: &str, index: &Index) -> String {
    format!(
        "CREATE {}INDEX {} ON {} ({})",
        if index.unique { "UNIQUE " } else { "" },
        quote(&index.name),
        quote(table),
        join_quoted(&index.columns)
    )
}

// ---------------------------------------------------------------------------
// reflection (SQLAlchemy's SQLiteDialect.get_* + alembic's column_reflect hook)

macro_rules! re {
    ($name:ident, $pattern:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($pattern).expect("valid regex"));
    };
}

re!(TYPE_RE, r"^([\w ]+)(\(.*?\))?");
re!(DIGITS_RE, r"(\d+)");
re!(PK_NAME_RE, r#"(?i)CONSTRAINT +(?:"(.+?)"|(\w+)) +PRIMARY KEY"#);
re!(
    FK_RE,
    concat!(
        r#"(?i)(?:CONSTRAINT +(?:"(.+?)"|(\w+)) +)?"#,
        r"FOREIGN KEY *\( *(.+?) *\) +",
        r#"REFERENCES +(?:(?:"(.+?)")|([a-z0-9_]+)) *\( *((?:(?:"[^"]+"|[a-z0-9_]+) *(?:, *)?)+)\) *"#,
        r"((?:ON (?:DELETE|UPDATE) (?:SET NULL|SET DEFAULT|CASCADE|RESTRICT|NO ACTION) *)*)",
        r"((?:NOT +)?DEFERRABLE)?",
        r"(?: +INITIALLY +(DEFERRED|IMMEDIATE))?"
    )
);
re!(COLS_IN_SIG_RE, r#"(?i)(?:"(.+?)")|([a-z0-9_]+)"#);
re!(ON_SPLIT_RE, r" *\bON\b *");
re!(UNIQUE_RE, r#"(?i)(?:CONSTRAINT +(?:"(.+?)"|(\w+)) +)?UNIQUE *\((.+?)\)"#);
re!(INLINE_UNIQUE_RE, r#"(?i)(?:(".+?")|(?:[\[`])?([a-z0-9_]+)(?:[\]`])?)[\t ]+[a-z0-9_ ]+?[\t ]+UNIQUE"#);
re!(
    CHECK_RE,
    r#"(?i)(?:CONSTRAINT\s+("(?:[^"]|"")+"|'(?:[^']|'')+'|\[(?:[^\]]|\]\])+\]|`(?:[^`]|``)+`|\S+)\s+)?CHECK\s*\("#
);
re!(DEFAULT_SINGLE_CHAR_RE, r"^[0-9\.]$");
re!(DEFAULT_QUOTED_RE, r"^'.+'$");
re!(DEFAULT_PARENS_RE, r"^\(.+\)$");
re!(UNSUPPORTED_TABLE_RE, r"(?i)\bAUTOINCREMENT\b|WITHOUT\s+ROWID");

/// `SQLiteDialect._resolve_type_affinity` followed by the type compiler.
pub(super) fn resolve_type(declared: &str) -> Result<ColumnType> {
    let declared = declared.to_uppercase();
    let (name, args): (String, Option<String>) = match TYPE_RE.captures(&declared) {
        Some(c) => (c[1].to_string(), c.get(2).map(|m| m.as_str().to_string())),
        // no match: coltype "" and args "" (which is "not None")
        None => (String::new(), Some(String::new())),
    };
    let args: Vec<u64> = match &args {
        Some(a) => DIGITS_RE
            .find_iter(a)
            .map(|m| m.as_str().parse::<u64>().with_context(|| format!("type argument in {declared:?}")))
            .collect::<Result<_>>()?,
        None => Vec::new(),
    };
    let base = match name.as_str() {
        "BOOL" => "BOOLEAN",
        "DATE_CHAR" => "DATE",
        "DATETIME_CHAR" => "DATETIME",
        "TIME_CHAR" => "TIME",
        "INT" => "INTEGER",
        "BIGINT" | "BLOB" | "BOOLEAN" | "CHAR" | "DATE" | "DATETIME" | "DOUBLE" | "DECIMAL" | "FLOAT" | "INTEGER"
        | "JSON" | "NUMERIC" | "REAL" | "SMALLINT" | "TEXT" | "TIME" | "TIMESTAMP" | "VARCHAR" | "NVARCHAR"
        | "NCHAR" => name.as_str(),
        n if n.contains("INT") => "INTEGER",
        n if n.contains("CHAR") || n.contains("CLOB") || n.contains("TEXT") => "TEXT",
        n if n.contains("BLOB") || n.is_empty() => {
            bail!("column type {declared:?} reflects as NullType, which SQLAlchemy cannot render")
        }
        n if n.contains("REAL") || n.contains("FLOA") || n.contains("DOUB") => "REAL",
        _ => "NUMERIC",
    };
    let affinity = match base {
        "CHAR" | "VARCHAR" | "NCHAR" | "NVARCHAR" | "TEXT" => Affinity::String,
        "JSON" => Affinity::Json,
        _ => Affinity::Other,
    };
    // The positional arguments each SQLAlchemy type accepts; too many raises
    // TypeError, which reflection answers with the argument-less type.
    let sql = match (base, args.as_slice()) {
        ("CHAR" | "VARCHAR" | "NCHAR" | "NVARCHAR" | "TEXT", [n]) => format!("{base}({n})"),
        ("CHAR" | "VARCHAR" | "NCHAR" | "NVARCHAR" | "TEXT", [_, _, ..]) => {
            bail!("unsupported column type {declared:?} (collation argument)")
        }
        ("NUMERIC" | "DECIMAL", [p]) => format!("{base}({p})"),
        ("NUMERIC" | "DECIMAL", [p, s]) => format!("{base}({p}, {s})"),
        ("NUMERIC" | "DECIMAL" | "FLOAT" | "REAL" | "DOUBLE" | "BOOLEAN", [_, ..]) => {
            bail!("unsupported column type {declared:?} (arguments)")
        }
        _ => base.to_string(),
    };
    Ok(ColumnType { sql, affinity })
}

/// alembic's `SQLiteImpl.autogen_column_reflect`: SQL-expression defaults
/// get parenthesised.
fn reflect_default(default: Option<String>) -> Option<String> {
    let d = default?;
    if d.is_empty()
        || DEFAULT_SINGLE_CHAR_RE.is_match(&d)
        || DEFAULT_QUOTED_RE.is_match(&d)
        || DEFAULT_PARENS_RE.is_match(&d)
    {
        Some(d)
    } else {
        Some(format!("({d})"))
    }
}

pub(super) struct RawColumn {
    pub name: String,
    pub declared: String,
    pub notnull: bool,
    pub default: Option<String>,
    pub pk: i64,
}

/// `PRAGMA table_xinfo`, without hidden columns (as `get_columns`).
pub(super) async fn raw_columns(conn: &mut SqliteConnection, table: &str) -> Result<Vec<RawColumn>> {
    let rows = sqlx::query(&format!("PRAGMA main.table_xinfo({})", pragma_arg(table))).fetch_all(&mut *conn).await?;
    let mut out = Vec::new();
    for row in rows {
        let hidden: i64 = row.try_get(6)?;
        if hidden == 1 {
            continue;
        }
        let name: String = row.try_get(1)?;
        if hidden != 0 {
            bail!("generated column {table}.{name} is not supported");
        }
        out.push(RawColumn {
            name,
            declared: row.try_get::<Option<String>, _>(2)?.unwrap_or_default(),
            notnull: row.try_get::<i64, _>(3)? != 0,
            default: row.try_get(4)?,
            pk: row.try_get(5)?,
        });
    }
    Ok(out)
}

fn pragma_arg(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

pub(super) async fn table_sql(conn: &mut SqliteConnection, table: &str) -> Result<Option<String>> {
    Ok(sqlx::query_scalar("SELECT sql FROM main.sqlite_master WHERE name = ? AND type IN ('table', 'view')")
        .bind(table)
        .fetch_optional(&mut *conn)
        .await?
        .flatten())
}

async fn pk_columns(conn: &mut SqliteConnection, table: &str) -> Result<Vec<String>> {
    let mut cols: Vec<RawColumn> = raw_columns(conn, table).await?.into_iter().filter(|c| c.pk > 0).collect();
    cols.sort_by_key(|c| c.pk);
    Ok(cols.into_iter().map(|c| c.name).collect())
}

fn cols_in_sig(sig: &str) -> Vec<String> {
    COLS_IN_SIG_RE
        .captures_iter(sig)
        .map(|c| c.get(1).or_else(|| c.get(2)).map_or_else(String::new, |m| m.as_str().to_string()))
        .collect()
}

/// `SQLiteDialect.get_foreign_keys`.
pub(super) async fn foreign_keys(conn: &mut SqliteConnection, table: &str) -> Result<Vec<ForeignKey>> {
    let rows = sqlx::query(&format!("PRAGMA main.foreign_key_list({})", pragma_arg(table))).fetch_all(&mut *conn).await?;
    let mut by_id: Vec<(i64, ForeignKey)> = Vec::new();
    for row in rows {
        let id: i64 = row.try_get(0)?;
        let rtbl: String = row.try_get(2)?;
        let lcol: String = row.try_get(3)?;
        let rcol: Option<String> = row.try_get(4)?;
        let pos = if let Some(pos) = by_id.iter().position(|(i, _)| *i == id) {
            pos
        } else {
            let referred_columns = if rcol.is_none() {
                if table_exists(conn, &rtbl).await? { pk_columns(conn, &rtbl).await? } else { Vec::new() }
            } else {
                Vec::new()
            };
            by_id.push((
                id,
                ForeignKey {
                    name: None,
                    columns: Vec::new(),
                    referred_table: rtbl,
                    referred_columns,
                    ondelete: None,
                    onupdate: None,
                    deferrable: None,
                    initially: None,
                },
            ));
            by_id.len() - 1
        };
        let fk = &mut by_id[pos].1;
        fk.columns.push(lcol);
        if let Some(rcol) = rcol {
            fk.referred_columns.push(rcol);
        }
    }
    let signature = |cols: &[String], tbl: &str, refs: &[String]| -> Vec<String> {
        cols.iter().cloned().chain(std::iter::once(tbl.to_string())).chain(refs.iter().cloned()).collect()
    };
    // dict comprehension: first key position, last value
    let mut keys: Vec<(Vec<String>, ForeignKey)> = Vec::new();
    for (_, fk) in by_id {
        let sig = signature(&fk.columns, &fk.referred_table, &fk.referred_columns);
        if let Some(slot) = keys.iter_mut().find(|(s, _)| *s == sig) {
            slot.1 = fk;
        } else {
            keys.push((sig, fk));
        }
    }
    let mut out = Vec::new();
    if let Some(sql) = table_sql(conn, table).await? {
        for c in FK_RE.captures_iter(&sql) {
            let name = c.get(1).or_else(|| c.get(2)).map(|m| m.as_str().to_string());
            let constrained = cols_in_sig(&c[3]);
            let referred_table = c.get(4).or_else(|| c.get(5)).map_or("", |m| m.as_str()).to_string();
            let referred = cols_in_sig(&c[6]);
            let referred = if referred.is_empty() { constrained.clone() } else { referred };
            let mut ondelete = None;
            let mut onupdate = None;
            for token in ON_SPLIT_RE.split(&c[7].to_uppercase()) {
                if let Some(rest) = token.strip_prefix("DELETE") {
                    let v = rest.trim();
                    if !v.is_empty() && v != "NO ACTION" {
                        ondelete = Some(v.to_string());
                    }
                } else if let Some(rest) = token.strip_prefix("UPDATE") {
                    let v = rest.trim();
                    if !v.is_empty() && v != "NO ACTION" {
                        onupdate = Some(v.to_string());
                    }
                }
            }
            let deferrable = c.get(8).map(|m| !m.as_str().to_uppercase().contains("NOT"));
            let initially = c.get(9).map(|m| m.as_str().to_uppercase());
            let sig = signature(&constrained, &referred_table, &referred);
            let Some(pos) = keys.iter().position(|(s, _)| *s == sig) else {
                continue; // SQLAlchemy warns and skips
            };
            let (_, mut fk) = keys.remove(pos);
            fk.name = name;
            fk.ondelete = ondelete;
            fk.onupdate = onupdate;
            fk.deferrable = deferrable;
            fk.initially = initially;
            out.push(fk);
        }
    }
    out.extend(keys.into_iter().map(|(_, fk)| fk));
    Ok(out)
}

/// `PRAGMA index_list` + `index_info`, as `get_indexes` (auto indexes
/// optional; expression indexes dropped like SQLAlchemy does).
pub(super) async fn indexes(conn: &mut SqliteConnection, table: &str, include_auto: bool) -> Result<Vec<Index>> {
    let rows = sqlx::query(&format!("PRAGMA main.index_list({})", pragma_arg(table))).fetch_all(&mut *conn).await?;
    let mut out = Vec::new();
    for row in rows {
        let name: String = row.try_get(1)?;
        if !include_auto && name.starts_with("sqlite_autoindex") {
            continue;
        }
        let unique: i64 = row.try_get(2)?;
        let partial: i64 = row.try_get(4)?;
        if partial != 0 {
            bail!("partial index {name} on {table} is not supported");
        }
        let info = sqlx::query(&format!("PRAGMA main.index_info({})", pragma_arg(&name))).fetch_all(&mut *conn).await?;
        let mut columns = Vec::new();
        let mut expression = false;
        for r in info {
            match r.try_get::<Option<String>, _>(2)? {
                Some(c) => columns.push(c),
                None => expression = true,
            }
        }
        if expression {
            tracing::warn!(index = %name, "skipping expression-based index, as the old stack's batch mode does");
            continue;
        }
        out.push(Index { name, unique: unique != 0, columns });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

async fn table_exists(conn: &mut SqliteConnection, table: &str) -> Result<bool> {
    Ok(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM main.sqlite_master WHERE type = 'table' AND name = ?")
        .bind(table)
        .fetch_one(&mut *conn)
        .await?
        > 0)
}

fn unique_constraints(sql: &str, auto_indexes: &[Index]) -> Vec<Constraint> {
    let mut auto: Vec<(Vec<String>, ())> = Vec::new();
    for idx in auto_indexes.iter().filter(|i| i.name.starts_with("sqlite_autoindex")) {
        if !auto.iter().any(|(s, ())| *s == idx.columns) {
            auto.push((idx.columns.clone(), ()));
        }
    }
    let mut parsed: Vec<(Option<String>, Vec<String>)> = Vec::new();
    for c in UNIQUE_RE.captures_iter(sql) {
        let name = c.get(1).or_else(|| c.get(2)).map(|m| m.as_str().to_string());
        parsed.push((name, cols_in_sig(&c[3])));
    }
    for c in INLINE_UNIQUE_RE.captures_iter(sql) {
        let raw = c.get(1).or_else(|| c.get(2)).map_or("", |m| m.as_str());
        parsed.push((None, cols_in_sig(raw)));
    }
    let mut out = Vec::new();
    for (name, columns) in parsed {
        if let Some(pos) = auto.iter().position(|(s, ())| *s == columns) {
            auto.remove(pos);
            out.push(Constraint::Unique { name, columns });
        }
    }
    out
}

/// Named CHECK constraints (unnamed ones are skipped by batch mode).
fn check_constraints(sql: &str) -> Vec<Constraint> {
    let mut out: Vec<(String, String)> = Vec::new();
    for m in CHECK_RE.captures_iter(sql) {
        let whole = m.get(0).expect("match");
        // (?<![A-Za-z0-9_]) in front of the match
        if sql[..whole.start()].chars().next_back().is_some_and(|ch| ch.is_ascii_alphanumeric() || ch == '_') {
            continue;
        }
        let name = m.get(1).map(|n| unquote_constraint_name(n.as_str()));
        let start = whole.end();
        let mut depth = 1;
        let (mut in_single, mut in_double) = (false, false);
        let mut text = None;
        for (pos, ch) in sql[start..].char_indices() {
            match ch {
                '\'' if !in_double => in_single = !in_single,
                '"' if !in_single => in_double = !in_double,
                '(' if !in_single && !in_double => depth += 1,
                ')' if !in_single && !in_double => {
                    depth -= 1;
                    if depth == 0 {
                        text = Some(sql[start..start + pos].trim().to_string());
                        break;
                    }
                }
                _ => {}
            }
        }
        if let (Some(name), Some(text)) = (name, text) {
            out.push((name, text));
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out.into_iter().map(|(name, sql)| Constraint::Check { name: Some(name), sql }).collect()
}

fn unquote_constraint_name(name: &str) -> String {
    let b = name.as_bytes();
    if b.len() >= 3 {
        let (first, last) = (b[0], b[b.len() - 1]);
        if (first == last && matches!(first, b'"' | b'\'' | b'`')) || (first == b'[' && last == b']') {
            return name[1..name.len() - 1].to_string();
        }
    }
    name.to_string()
}

/// `Table(name, MetaData(), autoload_with=conn)` as batch mode sees it.
async fn reflect(conn: &mut SqliteConnection, table: &str) -> Result<Reflected> {
    let sql = table_sql(conn, table).await?.with_context(|| format!("no table {table}"))?;
    if UNSUPPORTED_TABLE_RE.is_match(&sql) {
        bail!("table {table} uses AUTOINCREMENT or WITHOUT ROWID, which this port does not rebuild");
    }
    let raw = raw_columns(conn, table).await?;
    let mut columns = Vec::new();
    for c in &raw {
        let ty = resolve_type(&c.declared).with_context(|| format!("column {table}.{}", c.name))?;
        columns.push(Column {
            name: c.name.clone(),
            ty,
            nullable: !c.notnull,
            default: reflect_default(c.default.clone()),
            transfer: Some(format!("{}.{}", quote(table), quote(&c.name))),
        });
    }
    let mut pk: Vec<&RawColumn> = raw.iter().filter(|c| c.pk > 0).collect();
    pk.sort_by_key(|c| c.pk);
    let pk_columns: Vec<String> = pk.into_iter().map(|c| c.name.clone()).collect();
    let pk_name = PK_NAME_RE.captures(&sql).and_then(|c| c.get(1).or_else(|| c.get(2))).map(|m| m.as_str().to_string());

    let mut named = Vec::new();
    let mut unnamed = Vec::new();
    let mut push = |c: Constraint| {
        if c.name().is_some() { named.push(c) } else { unnamed.push(c) }
    };
    if !pk_columns.is_empty() {
        push(Constraint::PrimaryKey { name: pk_name, columns: pk_columns });
    }
    for fk in foreign_keys(conn, table).await? {
        push(Constraint::Foreign(fk));
    }
    let all_indexes = indexes(conn, table, true).await?;
    for uq in unique_constraints(&sql, &all_indexes) {
        push(uq);
    }
    for ck in check_constraints(&sql) {
        push(ck);
    }
    let indexes = all_indexes.into_iter().filter(|i| !i.name.starts_with("sqlite_autoindex")).collect();
    Ok(Reflected { name: table.to_string(), columns, named, unnamed, indexes, new_indexes: Vec::new() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn types_follow_sqlalchemy_affinity() {
        let r = |t: &str| resolve_type(t).map_or_else(|e| format!("error: {e}"), |t| t.sql);
        assert_eq!(r("CHAR(32)"), "CHAR(32)");
        assert_eq!(r("varchar"), "VARCHAR");
        assert_eq!(r("VARCHAR (64)"), "TEXT(64)");
        assert_eq!(r("INT(11)"), "INTEGER");
        assert_eq!(r("DOUBLE PRECISION"), "REAL");
        assert_eq!(r("NUMERIC(10, 2)"), "NUMERIC(10, 2)");
        assert_eq!(r("UUID"), "NUMERIC");
        assert_eq!(r("DATETIME"), "DATETIME");
        assert!(r("").starts_with("error"));
    }

    #[test]
    fn defaults_get_parenthesised_like_alembic() {
        assert_eq!(reflect_default(Some("0".into())).as_deref(), Some("0"));
        assert_eq!(reflect_default(Some("10".into())).as_deref(), Some("(10)"));
        assert_eq!(reflect_default(Some("'standard'".into())).as_deref(), Some("'standard'"));
        assert_eq!(reflect_default(Some("CURRENT_TIMESTAMP".into())).as_deref(), Some("(CURRENT_TIMESTAMP)"));
        assert_eq!(reflect_default(Some("(2 + 3)".into())).as_deref(), Some("(2 + 3)"));
    }

    #[test]
    fn quoting_matches_sqlalchemy() {
        assert_eq!(quote("index"), "\"index\"");
        assert_eq!(quote("key"), "\"key\"");
        assert_eq!(quote("user"), "user");
        assert_eq!(quote("Mixed Case"), "\"Mixed Case\"");
        assert_eq!(quote("owner_id"), "owner_id");
    }
}
