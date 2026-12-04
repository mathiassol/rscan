use super::Ctx;
use crate::cli::ConfigAction;
use crate::config::{Config, config_path, normalize};
use crate::ui;
use anyhow::{Result, bail};
use console::style;

pub fn path(ctx: &Ctx, query: &str) -> Result<()> {
    match ctx.lookup_name(query) {
        Some(p) => {
            println!("{}", p.display());
            Ok(())
        }
        None => bail!("no project matching '{query}'"),
    }
}

pub fn config(ctx: &Ctx, action: Option<ConfigAction>) -> Result<()> {
    let mut cfg = ctx.cfg.clone();
    match action.unwrap_or(ConfigAction::Show) {
        ConfigAction::Show => {
            if ctx.json {
                println!("{}", serde_json::to_string_pretty(&cfg)?);
                return Ok(());
            }
            ui::title("config", &ui::short_path(&config_path()));
            let roots = if cfg.roots.is_empty() {
                format!(
                    "{} {}",
                    ui::short_path(&dirs::home_dir().unwrap_or_default()),
                    style("(default: home folder)").dim()
                )
            } else {
                cfg.roots
                    .iter()
                    .map(|r| ui::short_path(r))
                    .collect::<Vec<_>>()
                    .join("\n               ")
            };
            println!("  {}      {roots}", style("roots").bold());
            println!("  {}  {}", style("max_depth").bold(), cfg.max_depth);
            println!("  {}  {} days", style("stale_days").bold(), cfg.stale_days);
            println!(
                "  {} {}",
                style("update_check").bold(),
                if cfg.update_check {
                    "on (daily, in the background)"
                } else {
                    "off"
                }
            );
            println!(
                "  {}       {}",
                style("skip").bold(),
                if cfg.skip.is_empty() {
                    style("—").dim().to_string()
                } else {
                    cfg.skip.join(", ")
                }
            );
            println!();
            ui::hint(&format!(
                "Add a projects folder: {}",
                ui::cmd("rscan config add ~/projects")
            ));
            println!();
        }
        ConfigAction::Add { path } => {
            let p = normalize(&path);
            if !p.is_dir() {
                bail!("{} is not a folder", p.display());
            }
            if !cfg.roots.contains(&p) {
                cfg.roots.push(p.clone());
            }
            cfg.save()?;
            println!(
                "  {} Added {}",
                style("✓").green().bold(),
                ui::short_path(&p)
            );
        }
        ConfigAction::Remove { path } => {
            let p = normalize(&path);
            let before = cfg.roots.len();
            cfg.roots.retain(|r| r != &p && r != &path);
            if cfg.roots.len() == before {
                bail!("{} is not a configured root", path.display());
            }
            cfg.save()?;
            println!(
                "  {} Removed {}",
                style("✓").green().bold(),
                ui::short_path(&p)
            );
        }
        ConfigAction::Path => println!("{}", config_path().display()),
        ConfigAction::Reset => {
            Config::default().save()?;
            println!("  {} Config reset to defaults", style("✓").green().bold());
        }
    }
    Ok(())
}
