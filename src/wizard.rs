use crate::config::Config;
use crate::error::{AlchemistError, Result};
use inquire::{Confirm, Select, Text};
use std::path::Path;

pub fn hash_password(password: &str) -> Result<String> {
    use argon2::{Argon2, PasswordHasher};
    use rand::TryRng;
    use rand::rngs::SysRng;

    let mut salt_bytes = [0u8; 16];
    SysRng
        .try_fill_bytes(&mut salt_bytes)
        .map_err(|e| AlchemistError::Unknown(format!("Failed to generate salt: {}", e)))?;

    let password_hash = Argon2::default()
        .hash_password_with_salt(password.as_bytes(), &salt_bytes)
        .map_err(|e| AlchemistError::Unknown(format!("Hashing failed: {}", e)))?
        .to_string();

    Ok(password_hash)
}

/// Interactive configuration wizard
pub struct ConfigWizard;

impl ConfigWizard {
    /// Run the configuration wizard and create config.toml
    pub async fn run(config_path: &Path, db: Option<&crate::db::Db>) -> Result<Config> {
        println!("\n╔═══════════════════════════════════════════════════════════════╗");
        println!("║                  ALCHEMIST CONFIGURATION WIZARD              ║");
        println!("╚═══════════════════════════════════════════════════════════════╝\n");

        println!("Welcome! This wizard will help you configure Alchemist.");
        println!("Press Enter to accept the default value shown in [brackets].\n");

        if config_path.exists() {
            let overwrite = Confirm::new("config.toml already exists. Overwrite it?")
                .with_default(false)
                .prompt()
                .map_err(|e| AlchemistError::Config(format!("Prompt failed: {}", e)))?;

            if !overwrite {
                return Err(AlchemistError::Config("Configuration cancelled".into()));
            }
        }

        // Section 0: Admin User (Optional if DB provided and has no users)
        let admin_user = if let Some(db) = db {
            if !db.has_users().await? {
                println!("\n┌─────────────────────────────────────────┐");
                println!("│ Section 0/4: Admin Account             │");
                println!("└─────────────────────────────────────────┘\n");
                let username = Text::new("Admin username:")
                    .with_default("admin")
                    .prompt()
                    .map_err(|e| AlchemistError::Config(format!("Prompt failed: {}", e)))?;

                let password = inquire::Password::new("Admin password:")
                    .with_display_mode(inquire::PasswordDisplayMode::Masked)
                    .prompt()
                    .map_err(|e| AlchemistError::Config(format!("Prompt failed: {}", e)))?;

                Some((username, password))
            } else {
                None
            }
        } else {
            None
        };

        // Section 1: Transcoding
        println!("\n┌─────────────────────────────────────────┐");
        println!("│ Section 1/4: Transcoding Settings      │");
        println!("└─────────────────────────────────────────┘\n");

        let size_threshold = Self::prompt_size_threshold()?;
        let min_bpp = Self::prompt_min_bpp()?;
        let min_file_size = Self::prompt_min_file_size()?;
        let concurrent_jobs = Self::prompt_concurrent_jobs()?;

        // Section 2: Hardware
        println!("\n┌─────────────────────────────────────────┐");
        println!("│ Section 2/4: Hardware Settings         │");
        println!("└─────────────────────────────────────────┘\n");

        let allow_cpu_fallback = Self::prompt_cpu_fallback()?;
        let allow_cpu_encoding = Self::prompt_cpu_encoding()?;
        let cpu_preset = Self::prompt_cpu_preset()?;
        let preferred_vendor = Self::prompt_preferred_vendor()?;

        // Section 3: Scanner
        println!("\n┌─────────────────────────────────────────┐");
        println!("│ Section 3/4: Scanner Settings          │");
        println!("└─────────────────────────────────────────┘\n");

        let directories = Self::prompt_directories()?;

        // Build config
        let mut config = Config {
            appearance: crate::config::AppearanceConfig::default(),
            updates: crate::config::UpdatesConfig::default(),
            transcode: crate::config::TranscodeConfig {
                size_reduction_threshold: size_threshold,
                min_bpp_threshold: min_bpp,
                min_file_size_mb: min_file_size,
                concurrent_jobs,
                threads: 0,
                quality_profile: crate::config::QualityProfile::Balanced,
                output_codec: crate::config::OutputCodec::Av1,
                allow_fallback: crate::config::default_allow_fallback(),
                hdr_mode: crate::config::HdrMode::Preserve,
                tonemap_algorithm: crate::config::TonemapAlgorithm::Hable,
                tonemap_peak: crate::config::default_tonemap_peak(),
                tonemap_desat: crate::config::default_tonemap_desat(),
                subtitle_mode: crate::config::SubtitleMode::Copy,
                stream_rules: crate::config::StreamRules::default(),
                vmaf_min_score: None,
                max_source_height: 0,
                lossless_audio: crate::config::LosslessAudioMode::Opus,
            },
            hardware: crate::config::HardwareConfig {
                preferred_vendor,
                device_path: None,
                allow_cpu_fallback,
                cpu_preset,
                allow_cpu_encoding,
                cpu_lane_jobs: 0,
                cpu_lane_preset: 8,
                cpu_lane_crf: None,
            },
            scanner: crate::config::ScannerConfig {
                directories,
                watch_enabled: false,
                extra_watch_dirs: Vec::new(),
                aggressive_directory_pruning: false,
            },
            notifications: crate::config::NotificationsConfig::default(),
            files: crate::config::FileSettingsConfig::default(),
            schedule: crate::config::ScheduleConfig::default(),
            quality: crate::config::QualityConfig::default(),
            system: crate::config::SystemConfig::default(),
            integrations: crate::config::IntegrationsConfig::default(),
            mcp: crate::config::McpConfig::default(),
        };

        // The wizard does not ask about watch folders, notifications,
        // schedules, file settings or the theme. Keep what the database holds
        // for them (a lost config, or a 0.2.x install), or the next start
        // would project this file's empty sections over them (P1-18).
        if let Some(db) = db {
            let adoption = crate::settings::adopt_database_settings(db, &mut config).await?;
            if adoption.changed_config() {
                println!("\nKept from the database: {}.", adoption.summary());
            }
            for note in &adoption.notes {
                println!("  Note: {}", note);
            }
        }

        // Show summary
        Self::show_summary(&config);

        let confirm = Confirm::new("Save this configuration?")
            .with_default(true)
            .prompt()
            .map_err(|e| AlchemistError::Config(format!("Prompt failed: {}", e)))?;

        if !confirm {
            return Err(AlchemistError::Config("Configuration cancelled".into()));
        }

        // Write to file
        Self::write_config(config_path, &config)?;

        // config.toml now holds everything a 0.2.x database held, so startup
        // must not adopt it again: a row removed from the file before the
        // next start stays removed (P1-18). If this fails, the next start
        // finds nothing new to adopt and finishes it instead.
        if let Some(db) = db
            && db.legacy_settings_adoption_pending().await?
            && let Err(err) = db.finish_legacy_settings_adoption().await
        {
            println!(
                "Note: could not record that the database's settings are in config.toml: {err}"
            );
        }

        // Create user if requested
        if let Some((username, password)) = admin_user
            && let Some(db) = db
        {
            let password_hash = hash_password(&password)?;
            db.create_user(&username, &password_hash).await?;
            println!("✅ Admin user '{}' created", username);
        }

        println!("\n✅ Configuration saved to {}", config_path.display());
        println!("\nYou can now use Alchemist!");
        println!("  • Run: alchemist");
        println!("  • Edit: {}\n", config_path.display());

        Ok(config)
    }

    fn prompt_size_threshold() -> Result<f64> {
        println!("📏 Size Reduction Threshold");
        println!("   How much smaller must the output file be to keep it?\n");
        println!("   • 0.3 (30%) - Balanced (recommended)");
        println!("   • 0.2 (20%) - More aggressive");
        println!("   • 0.5 (50%) - Conservative\n");
        println!("   Files that don't compress enough are kept as-is.\n");

        let input = Text::new("Size reduction threshold:")
            .with_default("0.3")
            .with_help_message("Enter a value between 0.0 and 1.0")
            .prompt()
            .map_err(|e| AlchemistError::Config(format!("Prompt failed: {}", e)))?;

        input
            .parse::<f64>()
            .map_err(|_| AlchemistError::Config("Invalid number".into()))
    }

    fn prompt_min_bpp() -> Result<f64> {
        println!("\n🎨 Minimum Bits Per Pixel (BPP)");
        println!("   Skip files that are already heavily compressed.\n");
        println!("   • 0.10 - Good default (recommended)");
        println!("   • 0.05 - Very aggressive");
        println!("   • 0.20 - Conservative\n");
        println!("   Lower BPP = already compressed. Re-encoding destroys quality.\n");

        let input = Text::new("Minimum BPP threshold:")
            .with_default("0.1")
            .with_help_message("Typical range: 0.05 to 0.30")
            .prompt()
            .map_err(|e| AlchemistError::Config(format!("Prompt failed: {}", e)))?;

        input
            .parse::<f64>()
            .map_err(|_| AlchemistError::Config("Invalid number".into()))
    }

    fn prompt_min_file_size() -> Result<u64> {
        println!("\n📦 Minimum File Size");
        println!("   Skip small files to avoid wasting time.\n");
        println!("   • 50 MB  - Good for most libraries (recommended)");
        println!("   • 100 MB - Focus on movies/TV episodes");
        println!("   • 10 MB  - Process everything\n");

        let input = Text::new("Minimum file size (MB):")
            .with_default("50")
            .with_help_message("Files smaller than this are skipped")
            .prompt()
            .map_err(|e| AlchemistError::Config(format!("Prompt failed: {}", e)))?;

        input
            .parse::<u64>()
            .map_err(|_| AlchemistError::Config("Invalid number".into()))
    }

    fn prompt_concurrent_jobs() -> Result<usize> {
        println!("\n⚡ Concurrent Jobs");
        println!("   How many videos to transcode simultaneously.\n");
        println!("   • 1 - Safe default (CPU or single GPU)");
        println!("   • 2-4 - Powerful systems with dedicated GPU");
        println!("   • More = faster BUT uses more resources\n");
        println!("   ⚠️  CPU users: Use 1 only (CPU is very slow)\n");

        let input = Text::new("Number of concurrent jobs:")
            .with_default("1")
            .with_help_message("Recommended: 1-2 for most systems")
            .prompt()
            .map_err(|e| AlchemistError::Config(format!("Prompt failed: {}", e)))?;

        input
            .parse::<usize>()
            .map_err(|_| AlchemistError::Config("Invalid number".into()))
    }

    fn prompt_cpu_fallback() -> Result<bool> {
        println!("💻 CPU Fallback");
        println!("   Allow software encoding if no GPU is detected?\n");
        println!("   If enabled: App uses CPU when no GPU found (SLOW)");
        println!("   If disabled: App fails to start without GPU\n");
        println!("   ⚠️  CPU encoding is 10-50x slower than GPU!\n");

        Confirm::new("Enable CPU fallback?")
            .with_default(true)
            .with_help_message("Recommended: yes for compatibility")
            .prompt()
            .map_err(|e| AlchemistError::Config(format!("Prompt failed: {}", e)))
    }

    fn prompt_cpu_encoding() -> Result<bool> {
        println!("\n🔧 CPU Encoding");
        println!("   Explicitly allow CPU encoding in production?\n");
        println!("   Safety flag to prevent accidental slow transcodes.");
        println!("   Even with fallback enabled, you can block CPU jobs.\n");

        Confirm::new("Allow CPU encoding?")
            .with_default(true)
            .with_help_message("Recommended: yes (same as fallback)")
            .prompt()
            .map_err(|e| AlchemistError::Config(format!("Prompt failed: {}", e)))
    }

    fn prompt_cpu_preset() -> Result<crate::config::CpuPreset> {
        println!("\n⚙️  CPU Encoding Preset");
        println!("   How fast/slow should CPU encoding be?\n");
        println!("   • slow (0-4)   - Best quality, very slow");
        println!("   • medium (5-8) - Balanced (recommended)");
        println!("   • fast (9-12)  - Lower quality, faster");
        println!("   • faster (13)  - Lowest quality, fastest\n");

        let choices = vec!["medium", "slow", "fast", "faster"];

        Select::new("CPU preset:", choices)
            .with_help_message("Recommendation: medium for CPU encoding")
            .prompt()
            .map(|s| match s {
                "slow" => crate::config::CpuPreset::Slow,
                "fast" => crate::config::CpuPreset::Fast,
                "faster" => crate::config::CpuPreset::Faster,
                _ => crate::config::CpuPreset::Medium,
            })
            .map_err(|e| AlchemistError::Config(format!("Prompt failed: {}", e)))
    }

    fn prompt_preferred_vendor() -> Result<Option<String>> {
        println!("\n🎯 Preferred GPU Vendor (Optional)");
        println!("   Force a specific GPU if multiple are available.\n");
        println!("   Leave blank to auto-detect (recommended).\n");

        let set_vendor = Confirm::new("Set preferred vendor?")
            .with_default(false)
            .prompt()
            .map_err(|e| AlchemistError::Config(format!("Prompt failed: {}", e)))?;

        if !set_vendor {
            return Ok(None);
        }

        let choices = vec!["nvidia", "intel", "amd", "apple"];

        Select::new("Vendor:", choices)
            .prompt()
            .map(|s| Some(s.to_string()))
            .map_err(|e| AlchemistError::Config(format!("Prompt failed: {}", e)))
    }

    fn prompt_directories() -> Result<Vec<String>> {
        println!("📁 Auto-Scan Directories");
        println!("   Directories to automatically scan for media files.\n");
        println!("   Used in server mode for automatic discovery.");
        println!("   In CLI mode, you specify directories at runtime.\n");

        let add_dirs = Confirm::new("Add auto-scan directories?")
            .with_default(false)
            .with_help_message("Optional: can configure later")
            .prompt()
            .map_err(|e| AlchemistError::Config(format!("Prompt failed: {}", e)))?;

        if !add_dirs {
            return Ok(vec![]);
        }

        let mut directories = Vec::new();
        println!("\nEnter directories one at a time. Leave empty to finish.\n");

        loop {
            let dir = Text::new(&format!("Directory {}:", directories.len() + 1))
                .with_default("")
                .prompt()
                .map_err(|e| AlchemistError::Config(format!("Prompt failed: {}", e)))?;

            if dir.is_empty() {
                break;
            }

            let path = Path::new(&dir);
            if !path.exists() {
                println!("⚠️  Warning: {} does not exist", dir);
                let add_anyway = Confirm::new("Add anyway?")
                    .with_default(true)
                    .prompt()
                    .map_err(|e| AlchemistError::Config(format!("Prompt failed: {}", e)))?;

                if !add_anyway {
                    continue;
                }
            }

            directories.push(dir);
            println!("✓ Added");
        }

        Ok(directories)
    }

    fn show_summary(config: &Config) {
        println!("\n┌─────────────────────────────────────────┐");
        println!("│ 📋 Configuration Summary                │");
        println!("└─────────────────────────────────────────┘\n");

        println!("Transcoding:");
        println!(
            "  Size Reduction: {:.0}%",
            config.transcode.size_reduction_threshold * 100.0
        );
        println!("  Min BPP: {:.2}", config.transcode.min_bpp_threshold);
        println!("  Min File Size: {} MB", config.transcode.min_file_size_mb);
        println!("  Concurrent Jobs: {}\n", config.transcode.concurrent_jobs);

        println!("Hardware:");
        println!(
            "  CPU Fallback: {}",
            if config.hardware.allow_cpu_fallback {
                "Enabled"
            } else {
                "Disabled"
            }
        );
        println!(
            "  CPU Encoding: {}",
            if config.hardware.allow_cpu_encoding {
                "Enabled"
            } else {
                "Disabled"
            }
        );
        println!("  CPU Preset: {}", config.hardware.cpu_preset);
        if let Some(ref vendor) = config.hardware.preferred_vendor {
            println!("  Preferred Vendor: {}\n", vendor);
        } else {
            println!("  Preferred Vendor: Auto-detect\n");
        }

        println!("Scanner:");
        if config.scanner.directories.is_empty() {
            println!("  (No auto-scan directories)\n");
        } else {
            for d in &config.scanner.directories {
                println!("  📁 {}", d);
            }
            println!();
        }
    }

    fn write_config(path: &Path, config: &Config) -> Result<()> {
        let toml_content = toml::to_string_pretty(config)
            .map_err(|e| AlchemistError::Config(format!("Failed to serialize config: {}", e)))?;

        std::fs::write(path, toml_content)
            .map_err(|e| AlchemistError::Config(format!("Failed to write config: {}", e)))
    }
}

#[cfg(test)]
mod password_hash_tests {
    use argon2::password_hash::{PasswordVerifier, phc::PasswordHash};

    /// Made by `hash_password` with argon2 0.5.3, before the move to 0.6.
    /// Existing users' stored hashes look like this and must keep verifying.
    const ARGON2_05_HASH: &str = "$argon2id$v=19$m=19456,t=2,p=1$J2/t4XNmkHd5k6lLyOZRwg$WGwo+jMdfP2CNWYKWpD3zEbLJ+IIbu2hb1lLlH+f5lo";

    fn verifies(hash: &str, password: &str) -> bool {
        PasswordHash::new(hash).is_ok_and(|parsed| {
            argon2::Argon2::default()
                .verify_password(password.as_bytes(), &parsed)
                .is_ok()
        })
    }

    #[test]
    fn hashes_from_argon2_0_5_still_verify() {
        assert!(verifies(ARGON2_05_HASH, "correct horse battery staple"));
        assert!(!verifies(ARGON2_05_HASH, "correct horse battery stapler"));
    }

    #[test]
    fn new_hashes_verify_and_keep_the_argon2id_parameters() {
        let hash =
            super::hash_password("hunter2!").unwrap_or_else(|err| panic!("hashing failed: {err}"));
        assert!(
            hash.starts_with("$argon2id$v=19$m=19456,t=2,p=1$"),
            "unexpected hash parameters: {hash}"
        );
        assert!(verifies(&hash, "hunter2!"));
        assert!(!verifies(&hash, "hunter2"));
    }
}
