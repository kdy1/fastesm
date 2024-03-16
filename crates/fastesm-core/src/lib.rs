use anyhow::{bail, Context, Result};
use oxc_resolver::{ResolveOptions, Resolver};
use rayon::iter::{IntoParallelIterator, ParallelIterator};
use swc_core::{
  atoms::Atom,
  common::{
    comments::SingleThreadedComments,
    errors::{ColorConfig, Handler},
    SourceMap,
  },
  ecma::{
    ast::{EsVersion, Module, ModuleDecl, ModuleItem},
    parser::{self, parse_file_as_module, Syntax},
  },
};

use std::{
  path::{Path, PathBuf},
  sync::Arc,
};

struct Worker {
  resolver: Resolver,
}

struct ModuleRecord {
  exports: Vec<Atom>,
}

impl Worker {
  pub fn new() -> Result<Self> {
    let resolver = Resolver::new(ResolveOptions::default());

    Ok(Self { resolver })
  }

  fn patch_file(&self, path: &Path) -> Result<ModuleRecord> {
    let cm = Arc::new(SourceMap::default());
    let handler = Handler::with_tty_emitter(ColorConfig::Auto, true, false, Some(cm.clone()));
    let fm = cm
      .load_file(path)
      .with_context(|| format!("failed to load file at `{}`", path.display()))?;

    let syntax = match path.extension() {
      Some(ext) if ext == "ts" || ext == "tsx" => Syntax::Typescript(parser::TsConfig {
        tsx: ext == "tsx",
        decorators: true,
        dts: false,
        no_early_errors: true,
        disallow_ambiguous_jsx_like: true,
      }),
      Some(ext) if ext == "js" || ext == "jsx" => Syntax::Es(parser::EsConfig {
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

      _ => {
        bail!("unsupported file extension at `{}`", path.display());
      }
    };

    let comments = SingleThreadedComments::default();
    let mut errors = vec![];

    let module = parse_file_as_module(&fm, syntax, EsVersion::EsNext, Some(&comments), &mut errors);

    let module = match module {
      Ok(v) => v,
      Err(err) => {
        err.into_diagnostic(&handler).emit();

        for e in errors {
          e.into_diagnostic(&handler).emit();
        }

        return Err(anyhow::anyhow!(
          "failed to parse file at `{}`",
          path.display(),
        ));
      }
    };

    for e in errors {
      e.into_diagnostic(&handler).emit();
    }

    if handler.has_errors() {
      return Err(anyhow::anyhow!(
        "failed to parse file at `{}`",
        path.display(),
      ));
    }

    self.create_module_record(path, &module)
  }

  fn create_module_record(&self, path: &Path, module: &Module) -> Result<ModuleRecord> {
    let deps = get_export_alls(module)?;

    if deps.is_empty() {}

    let dep_records = deps
      .into_par_iter()
      .map(|module_specifier| {
        let path = self.resolve(path, &module_specifier)?;

        Ok((module_specifier, self.patch_file(&path)))
      })
      .collect::<Vec<_>>();

    Ok(ModuleRecord {})
  }

  fn resolve(&self, base: &Path, module_specifier: &str) -> Result<PathBuf> {
    Ok(
      self
        .resolver
        .resolve(base, module_specifier)
        .with_context(|| {
          format!(
            "failed to resolve module specifier `{}` from `{}`",
            module_specifier,
            base.display()
          )
        })?
        .into_path_buf(),
    )
  }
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
