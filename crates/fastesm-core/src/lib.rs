use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand};
use dashmap::DashSet;
use oxc_resolver::{ResolveOptions, Resolver};
use rayon::prelude::*;
use rustc_hash::FxHashMap;
use swc_core::{
  atoms::Atom,
  common::{
    comments::SingleThreadedComments,
    errors::{ColorConfig, Handler},
    SourceMap, DUMMY_SP,
  },
  ecma::{
    ast::{
      ClassDecl, Decl, EsVersion, ExportNamedSpecifier, ExportSpecifier, FnDecl, Id, Ident, Module,
      ModuleDecl, ModuleExportName, ModuleItem,
    },
    codegen::{self, text_writer::JsWriter},
    parser::{self, parse_file_as_module, Syntax},
    utils::find_pat_ids,
  },
};

use std::{
  fs, io,
  path::{Path, PathBuf},
  sync::Arc,
};

#[derive(Debug, Parser)]
#[command(version, about, long_about = None)]
struct CliArgs {
  #[clap(subcommand)]
  cmd: Cmd,
}

#[derive(Debug, Subcommand)]
enum Cmd {
  Patch(PatchArgs),
}

#[derive(Debug, Args)]
struct PatchArgs {
  #[clap(short, long)]
  recursive: bool,

  input: PathBuf,
}

pub fn exec(args: Vec<String>) -> Result<()> {
  let args = CliArgs::parse_from(args);

  match args.cmd {
    Cmd::Patch(cmd) => {
      let worker = Worker::new()?;

      let input = cmd.input.canonicalize()?;
      worker.start(&input)?;
    }
  }

  Ok(())
}

pub struct Worker {
  started: DashSet<PathBuf>,
  resolver: Resolver,
}

#[derive(Debug)]
struct ModuleRecord {
  exports: Vec<Atom>,
}

impl Worker {
  pub fn new() -> Result<Self> {
    let resolver = Resolver::new(ResolveOptions::default());

    Ok(Self {
      started: Default::default(),
      resolver,
    })
  }

  pub fn start(&self, path: &Path) -> Result<()> {
    if path.is_dir() {
      let entries = path
        .read_dir()
        .with_context(|| format!("failed to read directory at '{}'", path.display()))?
        .collect::<Result<Vec<_>, io::Error>>()?;

      entries.into_par_iter().for_each(|entry| {
        self.start(&entry.path()).unwrap();
      });
    } else {
      let result = self.patch_file(path);

      if result.is_err() {
        eprintln!(
          "Failed to process file at '{}': {error}",
          path.display(),
          error = result.err().unwrap()
        );
      }
    }

    Ok(())
  }

  fn patch_file(&self, path: &Path) -> Result<Option<ModuleRecord>> {
    if !self.started.insert(path.to_path_buf()) {
      return Ok(None);
    }

    let syntax = match path.extension() {
      Some(ext) if ext == "js" || ext == "jsx" || ext == "mjs" => Syntax::Es(parser::EsConfig {
        jsx: true,
        fn_bind: false,
        decorators: true,
        decorators_before_export: false,
        export_default_from: false,
        import_attributes: true,
        allow_super_outside_method: false,
        allow_return_outside_function: false,
        auto_accessors: true,
        explicit_resource_management: true,
      }),

      _ => return Ok(None),
    };
    // eprintln!("Processing file at '{}'", path.display());

    let cm = Arc::new(SourceMap::default());
    let handler = Handler::with_tty_emitter(ColorConfig::Auto, true, false, Some(cm.clone()));
    let fm = cm
      .load_file(path)
      .with_context(|| format!("failed to load file at '{}'", path.display()))?;

    let comments = SingleThreadedComments::default();
    let mut errors = vec![];

    let module = parse_file_as_module(&fm, syntax, EsVersion::EsNext, Some(&comments), &mut errors);

    let mut module = match module {
      Ok(v) => v,
      Err(err) => {
        // err.into_diagnostic(&handler).emit();

        // for e in errors {
        //   e.into_diagnostic(&handler).emit();
        // }

        return Err(anyhow::anyhow!(
          "failed to parse file at '{}'",
          path.display(),
        ));
      }
    };

    // for e in errors {
    //   e.into_diagnostic(&handler).emit();
    // }

    if handler.has_errors() {
      return Err(anyhow::anyhow!(
        "failed to parse file at '{}'",
        path.display(),
      ));
    }

    let deps = get_export_alls(&module)?;

    let mut exports = get_known_exports(&module)?;

    if deps.is_empty() {
      return Ok(Some(ModuleRecord { exports }));
    }

    // It contains export *, so we need to patch the file.

    let dep_records = deps
      .into_par_iter()
      .map(|module_specifier| {
        let path = self.resolve(path, &module_specifier)?;

        Ok((module_specifier, self.patch_file(&path)?))
      })
      .collect::<Result<FxHashMap<_, _>>>()
      .with_context(|| format!("failed to process dependencies of '{}'", path.display()))?;

    for (_, record) in &dep_records {
      match record {
        Some(record) => {
          exports.extend(
            record
              .exports
              .iter()
              .filter(|s| &***s != "default")
              .cloned(),
          );
        }
        // Abort
        None => return Ok(None),
      }
    }

    // Patch the file

    for item in &mut module.body {
      match item {
        ModuleItem::ModuleDecl(ModuleDecl::ExportAll(export)) => {
          let record = dep_records
            .get(&export.src.value)
            .unwrap()
            .as_ref()
            .unwrap();

          let mut specifiers = vec![];

          for export in &record.exports {
            if &**export == "default" {
              continue;
            }

            specifiers.push(ExportSpecifier::Named(ExportNamedSpecifier {
              span: DUMMY_SP,
              orig: ModuleExportName::Ident(Ident::new(export.clone(), DUMMY_SP)),
              exported: None,
              is_type_only: false,
            }));
          }
          *item =
            ModuleItem::ModuleDecl(ModuleDecl::ExportNamed(swc_core::ecma::ast::NamedExport {
              span: export.span,
              specifiers,
              src: Some(export.src.clone()),
              type_only: false,
              with: export.with.take(),
            }));
        }
        _ => {}
      }
    }

    // Codegen

    {
      let mut code = vec![];

      let mut emitter = codegen::Emitter {
        cfg: codegen::Config::default(),
        cm: cm.clone(),
        comments: Some(&comments),
        wr: JsWriter::new(cm.clone(), "\n", &mut code, None),
      };

      emitter.emit_module(&module).unwrap();

      fs::write(path, &code)
        .with_context(|| format!("failed to write file at '{}'", path.display()))?;
    }

    eprintln!("Processed file at '{}': {exports:?}", path.display());

    Ok(Some(ModuleRecord { exports }))
  }

  fn resolve(&self, base: &Path, module_specifier: &str) -> Result<PathBuf> {
    debug_assert!(base.is_absolute(), "base path must be absolute");

    Ok(
      self
        .resolver
        .resolve(base.parent().unwrap(), module_specifier)
        .with_context(|| {
          format!(
            "failed to resolve module specifier '{}' from '{}'",
            module_specifier,
            base.display()
          )
        })?
        .into_path_buf(),
    )
  }
}

fn get_known_exports(module: &Module) -> Result<Vec<Atom>> {
  let mut exports = vec![];

  for stmt in &module.body {
    match stmt {
      ModuleItem::ModuleDecl(stmt) => match stmt {
        ModuleDecl::ExportDecl(export) => match &export.decl {
          Decl::Class(ClassDecl { ident, .. }) | Decl::Fn(FnDecl { ident, .. }) => {
            exports.push(ident.sym.clone());
          }
          Decl::Var(v) => {
            let ids: Vec<Id> = find_pat_ids(&v.decls);
            for id in ids {
              exports.push(id.0.clone());
            }
          }
          Decl::Using(v) => {
            let ids: Vec<Id> = find_pat_ids(&v.decls);
            for id in ids {
              exports.push(id.0.clone());
            }
          }

          _ => {}
        },

        ModuleDecl::ExportNamed(export) => {
          for specifier in &export.specifiers {
            match specifier {
              ExportSpecifier::Named(named) => {
                let exported = named.exported.clone().unwrap_or_else(|| named.orig.clone());
                exports.push(match exported {
                  ModuleExportName::Ident(i) => i.sym.clone(),
                  ModuleExportName::Str(s) => s.value.clone(),
                });
              }
              ExportSpecifier::Default(_) => {
                exports.push("default".into());
              }
              ExportSpecifier::Namespace(s) => {
                exports.push(match &s.name {
                  ModuleExportName::Ident(i) => i.sym.clone(),
                  ModuleExportName::Str(s) => s.value.clone(),
                });
              }
            }
          }
        }

        ModuleDecl::ExportDefaultDecl(_) => exports.push("default".into()),

        ModuleDecl::ExportDefaultExpr(_) => exports.push("default".into()),

        _ => {}
      },
      _ => {}
    }
  }

  Ok(exports)
}

fn get_export_alls(module: &Module) -> Result<Vec<Atom>> {
  Ok(
    module
      .body
      .iter()
      .filter_map(|i| match i {
        ModuleItem::ModuleDecl(ModuleDecl::ExportAll(export)) => Some(export),
        _ => None,
      })
      .map(|e| e.src.value.clone())
      .collect(),
  )
}
