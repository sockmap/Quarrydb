use clap::{Args, Parser, Subcommand};
use quarrydb::engine::{Engine, Prepared, Request, with_large_stack};
use quarrydb::error::{Error, Result};
use quarrydb::exec::Limits;
use quarrydb::output::{Format, Written, write_rows};
use quarrydb::plan::explain::render;
use quarrydb::server::{self, ServerOptions};
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

#[derive(Parser)]
#[command(
    name = "quarry",
    version,
    about = "Query CSV and JSON Lines files with SQL"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    #[command(about = "Run a query and print the result")]
    Query {
        #[command(flatten)]
        source: SqlSource,
        #[arg(long, value_enum, default_value = "table", help = "Output format")]
        format: Format,
        #[command(flatten)]
        data: DataFolder,
        #[command(flatten)]
        limits: LimitOptions,
    },
    #[command(about = "Show how a query will run")]
    Explain {
        #[command(flatten)]
        source: SqlSource,
        #[arg(long, help = "Run the query and measure every step")]
        analyze: bool,
        #[arg(long, help = "Show the plan before optimization")]
        logical: bool,
        #[command(flatten)]
        data: DataFolder,
        #[command(flatten)]
        limits: LimitOptions,
    },
    #[command(about = "List the tables in the data folder")]
    Tables {
        #[command(flatten)]
        data: DataFolder,
    },
    #[command(about = "Show the columns of one table")]
    Schema {
        table: String,
        #[command(flatten)]
        data: DataFolder,
    },
    #[command(about = "Serve the query workbench on 127.0.0.1")]
    Serve {
        #[arg(
            long,
            default_value_t = 41500,
            help = "Port on 127.0.0.1; 0 picks a free one"
        )]
        port: u16,
        #[command(flatten)]
        data: DataFolder,
        #[command(flatten)]
        limits: LimitOptions,
    },
}

#[derive(Args)]
struct SqlSource {
    #[arg(
        required_unless_present = "file",
        help = "The SQL text, or - to read it from standard input"
    )]
    sql: Option<String>,
    #[arg(short, long, conflicts_with = "sql", help = "Read the SQL from a file")]
    file: Option<PathBuf>,
}

#[derive(Args)]
struct DataFolder {
    #[arg(
        short,
        long,
        default_value = ".",
        help = "Folder with .csv, .tsv, .jsonl and .ndjson files"
    )]
    data: PathBuf,
}

#[derive(Args)]
struct LimitOptions {
    #[arg(
        long,
        value_name = "SECONDS",
        help = "Stop a query after this long [server default: 30]"
    )]
    timeout: Option<u64>,
    #[arg(
        long,
        value_name = "ROWS",
        default_value_t = 20_000_000,
        help = "Most rows held in memory at once"
    )]
    max_buffered_rows: u64,
}

impl LimitOptions {
    fn limits(&self) -> Limits {
        Limits {
            timeout: self.timeout.map(Duration::from_secs),
            max_buffered_rows: self.max_buffered_rows,
            ..Limits::default()
        }
    }
}

impl SqlSource {
    fn read(&self) -> Result<String> {
        if let Some(path) = &self.file {
            return std::fs::read_to_string(path)
                .map_err(|error| Error::data(format!("cannot read {}: {error}", path.display())));
        }
        match self.sql.as_deref() {
            Some("-") | None => {
                let mut sql = String::new();
                std::io::stdin()
                    .read_to_string(&mut sql)
                    .map_err(|error| Error::data(format!("cannot read standard input: {error}")))?;
                Ok(sql)
            }
            Some(sql) => Ok(sql.to_string()),
        }
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match with_large_stack(|| execute(cli.command)).and_then(|outcome| outcome) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            note(&format!("{error}{}", hint_text(&error)));
            ExitCode::FAILURE
        }
    }
}

fn hint_text(error: &Error) -> String {
    error
        .hint
        .as_ref()
        .map_or(String::new(), |hint| format!("\n hint: {hint}"))
}

fn note(text: &str) {
    writeln!(std::io::stderr(), "{text}").ok();
}

fn show(text: &str) -> Result<()> {
    match writeln!(std::io::stdout(), "{text}") {
        Err(error) if error.kind() != std::io::ErrorKind::BrokenPipe => Err(Error::execution(
            format!("cannot write the output: {error}"),
        )),
        _ => Ok(()),
    }
}

fn execute(command: Command) -> Result<()> {
    match command {
        Command::Query {
            source,
            format,
            data,
            limits,
        } => {
            let sql = source.read()?;
            located(&sql, query(&data.data, &sql, format, limits.limits()))
        }
        Command::Explain {
            source,
            analyze,
            logical,
            data,
            limits,
        } => {
            let sql = source.read()?;
            located(
                &sql,
                explain(&data.data, &sql, analyze, logical, limits.limits()),
            )
        }
        Command::Tables { data } => tables(&data.data),
        Command::Schema { table, data } => schema(&data.data, &table),
        Command::Serve { port, data, limits } => serve(&data.data, port, &limits),
    }
}

fn located(sql: &str, outcome: Result<()>) -> Result<()> {
    outcome.map_err(|error| {
        if error.span.is_none() {
            return error;
        }
        let rendered = error.render(sql);
        let prefix = format!("{} error: ", error.kind.label());
        Error::new(
            error.kind,
            rendered.strip_prefix(&prefix).unwrap_or(&rendered),
        )
    })
}

fn query(folder: &Path, sql: &str, format: Format, limits: Limits) -> Result<()> {
    let engine = Engine::open(folder)?;
    let started = Instant::now();
    let prepared = match engine.prepare(sql)? {
        Request::Rows(prepared) => prepared,
        Request::Explain { prepared, analyze } => {
            return show_plan(&prepared, analyze, false, limits);
        }
    };
    let mut running = prepared.run(limits)?;
    let mut out = BufWriter::new(std::io::stdout().lock());
    let written = write_rows(&mut running, format, &mut out)?;
    if let (Format::Table, Written::Complete(rows)) = (format, written) {
        let noun = if rows == 1 { "row" } else { "rows" };
        let elapsed = started.elapsed().as_secs_f64() * 1000.0;
        note(&format!("{rows} {noun} in {elapsed:.1} ms"));
    }
    Ok(())
}

fn explain(folder: &Path, sql: &str, analyze: bool, logical: bool, limits: Limits) -> Result<()> {
    let engine = Engine::open(folder)?;
    match engine.prepare(sql)? {
        Request::Rows(prepared) => show_plan(&prepared, analyze, logical, limits),
        Request::Explain {
            prepared,
            analyze: asked,
        } => show_plan(&prepared, analyze || asked, logical, limits),
    }
}

fn show_plan(prepared: &Prepared, analyze: bool, logical: bool, limits: Limits) -> Result<()> {
    let plan = if logical {
        prepared.logical_plan()
    } else if analyze {
        prepared.measured_plan(limits)?
    } else {
        prepared.optimized_plan()
    };
    show(&render(&plan))
}

fn tables(folder: &Path) -> Result<()> {
    let engine = Engine::open(folder)?;
    let listings = engine.catalog().tables()?;
    if listings.is_empty() {
        note("no .csv, .tsv, .jsonl or .ndjson files in this folder");
    }
    for listing in listings {
        let summary = match &listing.table {
            Ok(table) => format!(
                "{}  {}  {} rows, {} columns",
                listing.entry.name,
                table.format.label(),
                table.row_count,
                table.columns.len()
            ),
            Err(error) => format!("{}  unreadable: {}", listing.entry.name, error.message),
        };
        show(&summary)?;
    }
    Ok(())
}

fn schema(folder: &Path, table: &str) -> Result<()> {
    let engine = Engine::open(folder)?;
    let table = engine.catalog().table(table)?;
    let width = table
        .columns
        .iter()
        .map(|column| column.name.chars().count())
        .max()
        .unwrap_or(0);
    show(&format!("{} ({} rows)", table.file, table.row_count))?;
    for column in &table.columns {
        show(&format!(
            "  {:width$}  {:<7}  {} null",
            column.name,
            column.data_type.to_string(),
            column.null_count
        ))?;
    }
    Ok(())
}

fn serve(folder: &Path, port: u16, limits: &LimitOptions) -> Result<()> {
    let engine = Engine::open(folder)?;
    let options = ServerOptions {
        port,
        timeout: Duration::from_secs(limits.timeout.unwrap_or(30)),
        max_buffered_rows: limits.max_buffered_rows,
    };
    let running = server::start(engine, &options)?;
    show(&format!(
        "Quarrydb workbench: http://127.0.0.1:{}",
        running.port()
    ))?;
    if !server::workbench_included() {
        note("this build has no workbench; run npm run build in ui, then cargo build");
    }
    running.wait();
    Ok(())
}
