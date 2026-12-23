//! The user's browser: which URLs a click may hand it, and the one way it is started
//! (`iota mcp login`, and a link clicked in the full screen).

use std::process::{Command, Stdio};

use super::env::Env;

/// Whether `url` is one a click in the conversation acts on: `http://`, `https://` or `mailto:`
/// (in any case). The URLs there come from model output, and the platform's opener runs whatever
/// handles a scheme — a local file, an application's own — so nothing else is handed to it.
pub fn is_web(url: &str) -> bool {
    ["http://", "https://", "mailto:"].iter().any(|scheme| {
        url.get(..scheme.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(scheme))
    })
}

/// Starts the user's browser on `url`: `$BROWSER` (a command line; the URL is appended) when set, else the
/// platform opener. The URL is one argument of the program, and no shell reads it: on Windows the
/// handler is called through `rundll32`, because `cmd /C start` would run what follows a `&` in it.
/// The child is detached (a thread of its own reaps it); only a spawn failure is reported.
pub fn open_url(env: &Env, url: &str) -> Result<(), String> {
    let (program, args): (String, Vec<String>) =
        match env.var("BROWSER").filter(|b| !b.trim().is_empty()) {
            Some(browser) => {
                let mut parts = browser.split_whitespace().map(str::to_owned);
                let program = parts.next().unwrap_or_default();
                (program, parts.collect())
            }
            None if cfg!(target_os = "macos") => ("open".to_owned(), Vec::new()),
            None if cfg!(windows) => (
                "rundll32".to_owned(),
                vec!["url.dll,FileProtocolHandler".to_owned()],
            ),
            None => ("xdg-open".to_owned(), Vec::new()),
        };
    let mut child = Command::new(&program)
        .args(&args)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("could not start {program}: {e}"))?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::is_web;
    #[cfg(unix)]
    use super::{Env, open_url};

    #[test]
    fn only_web_and_mail_links_are_opened() {
        for url in ["http://a", "https://a/b?c=d#e", "HTTPS://A", "mailto:a@b.c"] {
            assert!(is_web(url), "{url}");
        }
        for url in [
            "",
            "https",
            "https:/a",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "vscode://x",
            "docs/a.md",
            "--help",
            " https://a",
            "中文://a",
        ] {
            assert!(!is_web(url), "{url}");
        }
    }

    /// What a shell would act on reaches the program as it is, in one argument after `$BROWSER`'s own.
    #[cfg(unix)]
    #[test]
    #[allow(clippy::unwrap_used)]
    fn the_url_is_one_plain_argument() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let (stub, out) = (dir.path().join("browser"), dir.path().join("args"));
        let script = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" >'{0}.new' && mv '{0}.new' '{0}'\n",
            out.display()
        );
        std::fs::write(&stub, script).unwrap();
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
        let env = Env::fixed(&[("BROWSER", &format!("{} --new", stub.display()))]);
        let url = "https://a/$(touch pwned);`id`?x=1&y='2 3'";
        open_url(&env, url).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !out.exists() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(
            std::fs::read_to_string(&out).unwrap(),
            format!("--new\n{url}\n")
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_browser_that_is_not_there_is_named() {
        let env = Env::fixed(&[("BROWSER", "/nonexistent/browser")]);
        let err = open_url(&env, "https://a").expect_err("nothing to start");
        assert!(
            err.starts_with("could not start /nonexistent/browser: "),
            "{err}"
        );
    }
}
