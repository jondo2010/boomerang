//! Cargo discovery and resource inspection for linked application artifacts.
use anyhow::{bail, Context, Result};
mod manifest;
use cargo_metadata::{CargoOpt, Message, Metadata, MetadataCommand, Package};
use clap::Args;
use manifest::{inspect_artifact, MemoryRegion, MemoryRegions};
use serde::Deserialize;
use std::{
    ffi::OsString,
    io::Write,
    path::PathBuf,
    process::{Command, Stdio},
};

/// Cargo selection, build options, and optional explicit inspection inputs.
#[derive(Args)]
pub struct ResourceArgs {
    /// Inspect an existing artifact without a build. Add --manifest-path for package defaults.
    #[arg(long, conflicts_with_all = ["release", "profile", "target", "features", "all_features", "no_default_features", "bin"])]
    artifact: Option<PathBuf>,
    /// Path to the application or workspace Cargo.toml.
    #[arg(long)]
    manifest_path: Option<PathBuf>,
    /// Workspace package to inspect.
    #[arg(short = 'p', long)]
    package: Option<String>,
    /// Binary target. Defaults to default-run or the package's only binary.
    #[arg(long)]
    bin: Option<String>,
    /// Build with Cargo's release profile.
    #[arg(short = 'r', long, conflicts_with = "profile")]
    release: bool,
    /// Cargo build profile.
    #[arg(long)]
    profile: Option<String>,
    /// Build target. Cargo configuration supplies the default.
    #[arg(long)]
    target: Option<String>,
    /// Package features passed to Cargo. Repeat or use comma-separated names.
    #[arg(long, value_delimiter = ',')]
    features: Vec<String>,
    /// Enable every package feature.
    #[arg(long)]
    all_features: bool,
    /// Disable default package features.
    #[arg(long)]
    no_default_features: bool,
    /// Require an unchanged Cargo.lock.
    #[arg(long)]
    locked: bool,
    /// Disable Cargo network access.
    #[arg(long)]
    offline: bool,
    /// Flash region START:SIZE. Repeated values replace package flash defaults.
    #[arg(long, value_parser = region)]
    flash: Vec<MemoryRegion>,
    /// RAM region START:SIZE. Repeated values replace package RAM defaults.
    #[arg(long, value_parser = region)]
    ram: Vec<MemoryRegion>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
/// Board address ranges from the package manifest.
struct PackageRegions {
    #[serde(default)]
    /// Flash ranges in the same format as the command line.
    flash: Vec<String>,
    #[serde(default)]
    /// RAM ranges in the same format as the command line.
    ram: Vec<String>,
}

/// Parse the start address and byte count for one board region.
fn region(value: &str) -> Result<MemoryRegion, String> {
    let number = |value: &str| {
        match value.strip_prefix("0x") {
            Some(hex) => u64::from_str_radix(hex, 16),
            None => value.parse(),
        }
        .map_err(|_| format!("invalid memory value '{value}'"))
    };
    let (start, size) = value.split_once(':').ok_or("region requires START:SIZE")?;
    Ok(MemoryRegion {
        start: number(start)?,
        size: number(size)?,
    })
}
/// Use the Cargo executable that launched this command when available.
fn cargo() -> OsString {
    std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into())
}

/// Print the resource report even when an application exceeds its budget.
pub fn run(args: ResourceArgs) -> Result<bool> {
    let metadata =
        if args.artifact.is_none() || args.manifest_path.is_some() || args.package.is_some() {
            Some(args.metadata()?)
        } else {
            None
        };
    let package = metadata
        .as_ref()
        .map(|m| select_package(m, args.package.as_deref()))
        .transpose()?;
    let regions = args.regions(package)?;
    let artifact = match &args.artifact {
        Some(path) => path.clone(),
        None => args.build(package.expect("discovery selects a package"))?,
    };
    eprintln!("Inspecting {}", artifact.display());
    let bytes = std::fs::read(&artifact)
        .with_context(|| format!("cannot read artifact {}", artifact.display()))?;
    let manifest = inspect_artifact(&bytes, &regions)?;
    let mut stdout = std::io::stdout().lock();
    serde_json::to_writer_pretty(&mut stdout, &manifest)?;
    writeln!(stdout)?;
    Ok(manifest.passed)
}

impl ResourceArgs {
    /// Read workspace metadata without resolving dependency packages.
    fn metadata(&self) -> Result<Metadata> {
        let mut command = MetadataCommand::new();
        command.cargo_path(cargo()).no_deps();
        if let Some(path) = &self.manifest_path {
            command.manifest_path(path);
        }
        if !self.features.is_empty() {
            command.features(CargoOpt::SomeFeatures(self.features.clone()));
        }
        if self.all_features {
            command.features(CargoOpt::AllFeatures);
        }
        if self.no_default_features {
            command.features(CargoOpt::NoDefaultFeatures);
        }
        let mut options = Vec::new();
        if self.offline {
            options.push("--offline".into());
        }
        if self.locked {
            options.push("--locked".into());
        }
        command
            .other_options(options)
            .exec()
            .context("cannot read Cargo metadata")
    }
    /// Resolve the memory map from the command line or package metadata.
    fn regions(&self, package: Option<&Package>) -> Result<MemoryRegions> {
        let defaults = package
            .and_then(|p| p.metadata.get("boomerang"))
            .and_then(|m| m.get("resources"));
        let defaults: PackageRegions = defaults
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .context("invalid package.metadata.boomerang.resources")?
            .unwrap_or_default();
        let parse = |values: Vec<String>| {
            values
                .iter()
                .map(|v| region(v).map_err(anyhow::Error::msg))
                .collect::<Result<Vec<_>>>()
        };
        Ok(MemoryRegions {
            flash: if self.flash.is_empty() {
                parse(defaults.flash)?
            } else {
                self.flash.clone()
            },
            ram: if self.ram.is_empty() {
                parse(defaults.ram)?
            } else {
                self.ram.clone()
            },
        })
    }
    /// Build the selected package and locate its linked artifact.
    fn build(&self, package: &Package) -> Result<PathBuf> {
        let binaries = package
            .targets
            .iter()
            .filter(|t| t.is_bin())
            .collect::<Vec<_>>();
        let name = self.bin.as_ref().or(package.default_run.as_ref());
        let binary = match name {
            Some(name) => binaries
                .iter()
                .find(|t| &t.name == name)
                .copied()
                .with_context(|| format!("package '{}' has no binary '{name}'", package.name))?,
            None if binaries.len() == 1 => binaries[0],
            _ => bail!(
                "package '{}' requires --bin; available binaries: {}",
                package.name,
                binaries
                    .iter()
                    .map(|t| t.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        };
        let mut command = Command::new(cargo());
        command
            .args([
                "build",
                "--message-format=json-render-diagnostics",
                "--manifest-path",
            ])
            .arg(&package.manifest_path)
            .args(["--package", package.name.as_ref(), "--bin", &binary.name]);
        if self.release {
            command.arg("--release");
        }
        if let Some(profile) = &self.profile {
            command.args(["--profile", profile]);
        }
        if let Some(target) = &self.target {
            command.args(["--target", target]);
        }
        if !self.features.is_empty() {
            command.args(["--features", &self.features.join(",")]);
        }
        if self.all_features {
            command.arg("--all-features");
        }
        if self.no_default_features {
            command.arg("--no-default-features");
        }
        if self.locked {
            command.arg("--locked");
        }
        if self.offline {
            command.arg("--offline");
        }
        let output = command
            .stderr(Stdio::inherit())
            .output()
            .context("cannot start Cargo build")?;
        if !output.status.success() {
            bail!("Cargo build failed for package '{}'", package.name);
        }
        let mut artifacts = Vec::new();
        for message in Message::parse_stream(output.stdout.as_slice()) {
            if let Message::CompilerArtifact(artifact) =
                message.context("invalid Cargo build message")?
            {
                if artifact.package_id == package.id
                    && artifact.target.name == binary.name
                    && artifact.target.is_bin()
                {
                    if let Some(path) = artifact.executable {
                        artifacts.push(path.into_std_path_buf());
                    }
                }
            }
        }
        artifacts.sort();
        artifacts.dedup();
        match artifacts.as_slice() {
            [path] => Ok(path.clone()),
            _ => bail!(
                "Cargo did not identify one executable for binary '{}'",
                binary.name
            ),
        }
    }
}

/// Resolve the package name or select the unambiguous workspace package.
fn select_package<'a>(metadata: &'a Metadata, name: Option<&str>) -> Result<&'a Package> {
    if let Some(name) = name {
        return metadata
            .workspace_packages()
            .into_iter()
            .find(|p| p.name.as_str() == name)
            .with_context(|| format!("workspace has no package '{name}'"));
    }
    let defaults = metadata.workspace_default_packages();
    match defaults.as_slice() {
        [package] => Ok(package),
        _ => bail!(
            "workspace requires --package; available packages: {}",
            metadata
                .workspace_packages()
                .iter()
                .map(|p| p.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}
