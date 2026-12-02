use clap::{CommandFactory, Parser, ValueEnum, error::ErrorKind};
use indicatif::{ProgressBar, ProgressStyle};
use itertools::Itertools;
use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::{Result, Seek};
use std::path;
use std::{fs::File, io::Write};
use wiki_extractor::WikipediaIterator;

#[derive(Debug, Clone, ValueEnum)]
enum OutputFormat {
    Files,
    SingleFileWithIndex,
}

/// Extract articles from a Wikipedia dump
#[derive(Parser, Debug)]
#[command(version, about, long_about = None)]
struct Args {
    /// Path to the xml or xml.bz2 file containing the dump
    #[arg(short, long)]
    path: String,

    /// Number of articles to extract. -1 will extract all articles.
    #[arg(short, long, default_value_t = -1)]
    number_of_articles: i64,

    /// Where the output should be written to
    ///     files: Writes all files to the output_path directory
    ///     single-file-with-index: Generates two files <output_path>.txt and <output_path>.csv
    #[arg(short, long, verbatim_doc_comment)]
    output_path: String,

    /// Specify the format of the output:
    ///     files: Generates one file per article
    ///     single-file-with-index: Generates a single files containing all article texts and a CSV file.
    ///                             Every value in the CSV file represents the offset to an article.
    #[arg(long, verbatim_doc_comment)]
    output_format: OutputFormat,

    /// Stop at the first article that fails to be written (e.g. file name too long).
    /// By default, such articles are skipped with a warning, and a summary of the
    /// failures, grouped by type, is printed at the end.
    #[arg(short, long)]
    stop_on_error: bool,
}

/// Collects per-article write failures, grouped by type, unless running with `--stop-on-error`.
#[derive(Default)]
struct WarningTracker {
    /// Maps a failure type (e.g. "Failed to create file: File name too long (os error 36)") to its count.
    counts: BTreeMap<String, u64>,
}

impl WarningTracker {
    /// Handle a per-article error. Exits if `stop_on_error` is set,
    /// otherwise prints a warning above the progress bar and records it.
    fn handle(
        &mut self,
        args: &Args,
        bar: &ProgressBar,
        action: &str,
        target: &str,
        err: &std::io::Error,
    ) {
        if args.stop_on_error {
            bar.abandon();
            Args::command()
                .error(ErrorKind::Io, format!("{action} {target}. {err}"))
                .exit()
        }
        // `suspend` (unlike `println`) also prints when the bar is hidden, e.g. stderr redirected to a log.
        bar.suspend(|| eprintln!("warning: {action} {target}. {err}"));
        *self.counts.entry(format!("{action}: {err}")).or_default() += 1;
    }

    fn print_summary(&self) {
        if self.counts.is_empty() {
            return;
        }
        let total: u64 = self.counts.values().sum();
        eprintln!("\n{total} article(s) could not be written:");
        let width = self.counts.values().max().unwrap().to_string().len();
        for (kind, count) in self.counts.iter().sorted_by(|a, b| b.1.cmp(a.1)) {
            eprintln!("  {count:>width$}  {kind}");
        }
    }
}

fn main() {
    let args = Args::parse();
    match args.output_format {
        OutputFormat::Files => generate_files(args),
        OutputFormat::SingleFileWithIndex => generate_single_file_with_index(args),
    }
    .unwrap_or_else(|err| {
        Args::command()
            .error(ErrorKind::Io, format!("{err}"))
            .exit()
    });
}

fn generate_files(args: Args) -> Result<()> {
    let file = File::open(&args.path).unwrap_or_else(|err| {
        Args::command()
            .error(
                ErrorKind::Io,
                format!("Failed to open {}. {err}", args.path),
            )
            .exit()
    });
    let path_out = path::absolute(&args.output_path).unwrap_or_else(|err| {
        Args::command()
            .error(
                ErrorKind::Io,
                format!("Failed to create path from {}. {err}", args.output_path),
            )
            .exit()
    });
    if !path_out.exists() {
        std::fs::create_dir_all(&path_out).unwrap_or_else(|err| {
            Args::command()
                .error(
                    ErrorKind::Io,
                    &format!(
                        "Failed to create directory at {}. {err}",
                        path_out.to_str().unwrap_or("")
                    ),
                )
                .exit()
        });
    } else if !path_out.is_dir() {
        println!("The output path should be a directory.");
        Args::command()
            .error(
                ErrorKind::Io,
                &format!("{} is not a directory.", path_out.to_str().unwrap_or("")),
            )
            .exit();
    }
    let file_length = file.metadata()?.len();
    let bar = if args.number_of_articles != -1 {
        let bar = ProgressBar::new(args.number_of_articles as u64);
        bar.set_style(
            ProgressStyle::default_bar()
                .template("{bar:40.white/gray} {pos}/{len} ({eta})")
                .unwrap(),
        );
        bar
    } else {
        let bar = ProgressBar::new(file_length);
        bar.set_style(
            ProgressStyle::default_bar()
                .template("{bar:40.white/gray} {bytes}/{total_bytes} ({eta})")
                .unwrap(),
        );
        bar
    };

    let is_bz2 = args.path.ends_with(".bz2");
    let article_iter = if args.number_of_articles != -1 {
        WikipediaIterator::from_reader(file, is_bz2)
    } else {
        // Advance the bar by the bytes read from the input file (compressed bytes for .bz2),
        // matching the bar's total of file_length.
        WikipediaIterator::from_reader(bar.wrap_read(file), is_bz2)
    };
    let mut warnings = WarningTracker::default();
    for article in article_iter.take(if args.number_of_articles > 0 {
        args.number_of_articles as usize
    } else {
        usize::MAX
    }) {
        if args.number_of_articles != -1 {
            bar.inc(1);
        }
        let path = format!(
            "{}/{}.txt",
            path_out.to_str().expect("Strange output path"),
            article.title
        );
        let mut current_file = match File::create(&path) {
            Ok(f) => f,
            Err(err) => {
                warnings.handle(&args, &bar, "Failed to create file", &path, &err);
                continue;
            }
        };
        if let Err(err) = current_file.write_all(article.content.as_bytes()) {
            warnings.handle(&args, &bar, "Failed to write file", &path, &err);
            // Don't leave a truncated article behind.
            drop(current_file);
            let _ = std::fs::remove_file(&path);
        }
    }
    bar.finish();
    warnings.print_summary();
    Ok(())
}

fn generate_single_file_with_index(args: Args) -> Result<()> {
    let file = File::open(&args.path).unwrap_or_else(|err| {
        Args::command()
            .error(
                ErrorKind::Io,
                format!("Failed to open {}. {err}", args.path),
            )
            .exit()
    });
    let file_length = file.metadata()?.len();
    let path_content_file = format!("{}.txt", args.output_path);
    File::create(&path_content_file).unwrap_or_else(|err| {
        Args::command()
            .error(
                ErrorKind::Io,
                format!("Failed to create file {path_content_file}. {err}"),
            )
            .exit()
    });
    let path_index_file = format!("{}.csv", args.output_path);
    File::create(&path_index_file).unwrap_or_else(|err| {
        Args::command()
            .error(
                ErrorKind::Io,
                format!("Failed to create file {path_index_file}. {err}"),
            )
            .exit()
    });
    let mut content_file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path_content_file)
        .unwrap_or_else(|err| {
            Args::command()
                .error(
                    ErrorKind::Io,
                    format!("Failed to open file {path_content_file}. {err}"),
                )
                .exit()
        });
    let mut index_file = OpenOptions::new()
        .create(true)
        .write(true)
        .open(&path_index_file)
        .unwrap_or_else(|err| {
            Args::command()
                .error(
                    ErrorKind::Io,
                    format!("Failed to open file {path_index_file}. {err}"),
                )
                .exit()
        });
    let bar = if args.number_of_articles != -1 {
        let bar = ProgressBar::new(args.number_of_articles as u64);
        bar.set_style(
            ProgressStyle::default_bar()
                .template("{bar:40.white/gray} {pos}/{len} ({eta})")
                .unwrap(),
        );
        bar
    } else {
        let bar = ProgressBar::new(file_length);
        bar.set_style(
            ProgressStyle::default_bar()
                .template("{bar:40.white/gray} {bytes}/{total_bytes} ({eta})")
                .unwrap(),
        );
        bar
    };
    let mut warnings = WarningTracker::default();
    let mut current_text_offset = 0;
    let mut offsets: Vec<usize> = Vec::new();
    let is_bz2 = args.path.ends_with(".bz2");
    let article_iter = if args.number_of_articles != -1 {
        WikipediaIterator::from_reader(file, is_bz2)
    } else {
        // Advance the bar by the bytes read from the input file (compressed bytes for .bz2),
        // matching the bar's total of file_length.
        WikipediaIterator::from_reader(bar.wrap_read(file), is_bz2)
    };
    for article in article_iter.take(if args.number_of_articles > 0 {
        args.number_of_articles as usize
    } else {
        usize::MAX
    }) {
        let text = article.content.trim();
        if args.number_of_articles != -1 {
            bar.inc(1);
        }
        if let Err(err) = content_file.write_all(text.as_bytes()) {
            let target = format!("{path_content_file} (article {})", article.title);
            warnings.handle(&args, &bar, "Failed to write to content file", &target, &err);
            // A partial write may have happened; resync the offset with the actual file end
            // so the following articles' offsets stay correct. The failed article is skipped.
            match content_file.stream_position() {
                Ok(pos) => current_text_offset = pos as usize,
                Err(err) => {
                    // Without a trustworthy offset, the index would be silently corrupt.
                    bar.abandon();
                    Args::command()
                        .error(
                            ErrorKind::Io,
                            format!("Failed to determine position in content file after a write failure. {err}"),
                        )
                        .exit()
                }
            }
            continue;
        }
        offsets.push(current_text_offset);
        current_text_offset += text.len();
    }
    index_file
        .write_all(
            offsets
                .iter()
                .map(|n| n.to_string())
                .collect_vec()
                .join(",")
                .as_bytes(),
        )
        .unwrap_or_else(|err| {
            Args::command()
                .error(ErrorKind::Io, format!("Failed to write index file. {err}"))
                .exit()
        });
    bar.finish();
    warnings.print_summary();
    Ok(())
}
