// Licensed to the Apache Software Foundation (ASF) under one
// or more contributor license agreements.  See the NOTICE file
// distributed with this work for additional information
// regarding copyright ownership.  The ASF licenses this file
// to you under the Apache License, Version 2.0 (the
// "License"); you may not use this file except in compliance
// with the License.  You may obtain a copy of the License at
//
//   http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing,
// software distributed under the License is distributed on an
// "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
// KIND, either express or implied.  See the License for the
// specific language governing permissions and limitations
// under the License.

use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use ossie_microsoft::export::{bim_to_json, convert_ossie_to_semantic_model_with_bindings};
use ossie_microsoft::import::convert_semantic_model_to_ossie;
use ossie_microsoft::pbip::{export_powerbi_project, import_powerbi_project};
use ossie_microsoft::warn::{reset_warnings, take_warnings};
use ossie_microsoft::yaml::load_yaml;

#[derive(Parser)]
#[command(name = "ossie-microsoft-rs")]
struct Cli {
    #[arg(long, global = true)]
    strict: bool,
    #[arg(short, long, global = true)]
    quiet: bool,
    #[arg(long, global = true)]
    report: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    Import {
        #[arg(short, long)]
        input: PathBuf,
        #[arg(short, long)]
        output: Option<PathBuf>,
        #[arg(long)]
        translate_dax: bool,
        #[arg(long)]
        strict: bool,
        #[arg(short, long)]
        quiet: bool,
        #[arg(long)]
        report: Option<PathBuf>,
    },
    Export {
        #[arg(short, long)]
        input: PathBuf,
        #[arg(short, long)]
        output: Option<PathBuf>,
        #[arg(long)]
        pbip: Option<PathBuf>,
        #[arg(long)]
        force: bool,
        #[arg(long)]
        source_bindings: Option<PathBuf>,
        #[arg(long)]
        strict: bool,
        #[arg(short, long)]
        quiet: bool,
        #[arg(long)]
        report: Option<PathBuf>,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            eprintln!("Error: {error}");
            ExitCode::from(1)
        }
    }
}

fn run(cli: Cli) -> ossie_microsoft::Result<u8> {
    reset_warnings();
    let (strict, quiet, output_text) = match cli.command {
        Command::Import {
            input,
            output,
            translate_dax,
            strict,
            quiet,
            report: _,
        } => {
            let yaml = if input.is_dir()
                || input.extension().and_then(|ext| ext.to_str()) == Some("pbip")
            {
                import_powerbi_project(&input, translate_dax)?
            } else {
                let text = fs::read_to_string(&input)?;
                convert_semantic_model_to_ossie(&text, translate_dax)?
            };
            write_output(output.as_ref(), &yaml)?;
            (cli.strict || strict, cli.quiet || quiet, yaml)
        }
        Command::Export {
            input,
            output,
            pbip,
            force,
            source_bindings,
            strict,
            quiet,
            report: _,
        } => {
            let yaml = fs::read_to_string(&input)?;
            let bindings = if let Some(path) = source_bindings {
                Some(load_yaml(&fs::read_to_string(path)?)?)
            } else {
                None
            };
            let strict_flag = cli.strict || strict;
            if let Some(pbip) = pbip {
                let folder = export_powerbi_project(&yaml, &pbip, force)?;
                if !(cli.quiet || quiet) {
                    eprintln!("Wrote {}", folder.display());
                }
                (strict_flag, cli.quiet || quiet, String::new())
            } else {
                let bim = convert_ossie_to_semantic_model_with_bindings(
                    &yaml,
                    bindings.as_ref(),
                    strict_flag && bindings.is_some(),
                )?;
                let text = bim_to_json(&bim);
                write_output(output.as_ref(), &text)?;
                (strict_flag, cli.quiet || quiet, text)
            }
        }
    };
    let warnings = take_warnings();
    if !quiet {
        for warning in &warnings {
            eprintln!("{warning}");
        }
        if !warnings.is_empty() {
            eprintln!(
                "{} construct(s) could not be converted faithfully; see the messages above.",
                warnings.len()
            );
        }
    }
    let _ = output_text;
    if strict && !warnings.is_empty() {
        Ok(1)
    } else {
        Ok(0)
    }
}

fn write_output(path: Option<&PathBuf>, text: &str) -> ossie_microsoft::Result<()> {
    if let Some(path) = path {
        fs::write(path, text)?;
    } else {
        let mut stdout = io::stdout();
        stdout.write_all(text.as_bytes())?;
    }
    Ok(())
}
