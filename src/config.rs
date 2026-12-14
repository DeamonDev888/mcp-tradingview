use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct Config {
    pub host: String,
    pub port: u16,
    pub mcp_auth_token: Option<String>,
    pub session_id: Option<String>,
    pub session_id_sign: Option<String>,
    pub database_url: Option<String>,
    pub chart_dir: PathBuf,
    pub pine_dir: PathBuf,
    pub coinlist_dir: PathBuf,
    pub state_dir: PathBuf,
    pub obscura_bin: PathBuf,
    pub obscura_profile_dir: PathBuf,
    pub obscura_font_dir: Option<PathBuf>,
    pub browser_idle_timeout: Duration,
    pub http_timeout: Duration,
    pub max_inflight: usize,
    pub min_interval: Duration,
    pub failure_cooldown: Duration,
    pub cache_fresh_ttl: Duration,
    pub cache_stale_ttl: Duration,
}

fn resolve_path(raw: String, base: &Path) -> PathBuf {
    let p = PathBuf::from(raw.trim());
    if p.is_absolute() { p } else { base.join(p) }
}

fn find_in_path(bin_name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    #[cfg(windows)]
    let names = [format!("{bin_name}.exe"), bin_name.to_owned()];
    #[cfg(not(windows))]
    let names = [bin_name.to_owned()];

    for dir in std::env::split_paths(&path_var) {
        for name in &names {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn default_obscura_bin() -> PathBuf {
    #[cfg(windows)]
    {
        PathBuf::from("obscura.exe")
    }
    #[cfg(not(windows))]
    {
        PathBuf::from("/usr/local/bin/obscura")
    }
}

fn default_font_dir() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    let candidates = ["/System/Library/Fonts", "/Library/Fonts"];
    #[cfg(windows)]
    let candidates = [r"C:\Windows\Fonts"];
    #[cfg(all(not(target_os = "macos"), not(windows)))]
    let candidates = ["/usr/share/fonts", "/usr/local/share/fonts"];

    candidates
        .iter()
        .map(PathBuf::from)
        .find(|p| p.is_dir())
}

impl Config {
    pub fn from_env() -> Self {
        let host = std::env::var("TV_MCP_HOST").unwrap_or_else(|_| "127.0.0.1".to_owned());
        let port = std::env::var("TV_MCP_PORT")
            .ok()
            .and_then(|v| v.parse::<u16>().ok())
            .unwrap_or(3145);

        let mcp_auth_token = std::env::var("TV_MCP_AUTH_TOKEN")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());

        let session_id = std::env::var("TV_SESSION_ID")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        let session_id_sign = std::env::var("TV_SESSION_ID_SIGN")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        let database_url = std::env::var("TV_DATABASE_URL")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());

        let cwd = std::env::current_dir().unwrap_or_else(|_| std::env::temp_dir());
        let base_dir = std::env::var("TV_MCP_BASE_DIR")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .map(|s| resolve_path(s, &cwd))
            .unwrap_or(cwd);

        let chart_dir = std::env::var("TV_MCP_SCREENSHOT_DIR")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(|s| resolve_path(s, &base_dir))
            .unwrap_or_else(|| base_dir.join("charts"));
        let pine_dir = std::env::var("TV_MCP_PINE_DIR")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(|s| resolve_path(s, &base_dir))
            .unwrap_or_else(|| base_dir.join("pine-scripts"));
        let coinlist_dir = std::env::var("TV_MCP_COINLIST_DIR")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(|s| resolve_path(s, &base_dir))
            .unwrap_or_else(|| base_dir.join("assets").join("coinlist"));
        let state_dir = std::env::var("TV_MCP_STATE_DIR")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(|s| resolve_path(s, &base_dir))
            .unwrap_or_else(|| base_dir.join("state"));

        let obscura_bin = std::env::var("OBSCURA_BIN")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .map(|s| resolve_path(s, &base_dir))
            .or_else(|| find_in_path("obscura"))
            .unwrap_or_else(default_obscura_bin);
        let obscura_profile_dir = std::env::var("OBSCURA_STORAGE_DIR")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(|s| resolve_path(s, &base_dir))
            .unwrap_or_else(|| base_dir.join("obscura-profile"));
        let obscura_font_dir = std::env::var("OBSCURA_FONT_DIR")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(|s| resolve_path(s, &base_dir))
            .or_else(default_font_dir);
        let idle_secs = std::env::var("TV_BROWSER_IDLE_TIMEOUT_S")
            .or_else(|_| std::env::var("OBSCURA_IDLE_TIMEOUT_S"))
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(300);

        let timeout_secs = std::env::var("TV_MCP_HTTP_TIMEOUT_S")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(20);

        Self {
            host,
            port,
            mcp_auth_token,
            session_id,
            session_id_sign,
            database_url,
            chart_dir,
            pine_dir,
            coinlist_dir,
            state_dir,
            obscura_bin,
            obscura_profile_dir,
            obscura_font_dir,
            browser_idle_timeout: Duration::from_secs(idle_secs),
            http_timeout: Duration::from_secs(timeout_secs),
            max_inflight: 2,
            min_interval: Duration::from_millis(350),
            failure_cooldown: Duration::from_secs(15),
            cache_fresh_ttl: Duration::from_secs(60),
            cache_stale_ttl: Duration::from_secs(6 * 3600),
        }
    }

    pub fn bind_addr(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }

    pub fn cookie_header(&self) -> Option<String> {
        let mut parts = Vec::new();
        if let Some(ref sid) = self.session_id {
            parts.push(format!("sessionid={sid}"));
        }
        if let Some(ref sign) = self.session_id_sign {
            parts.push(format!("sessionid_sign={sign}"));
        }
        if parts.is_empty() {
            None
        } else {
            Some(parts.join("; "))
        }
    }

    pub fn has_auth(&self) -> bool {
        self.session_id.is_some()
    }
}
