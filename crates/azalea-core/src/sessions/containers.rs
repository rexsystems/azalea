//! Docker and Podman containers on the server: what is there, a shell or
//! the logs in a terminal, and start, stop and restart over a side channel.

use super::manager::SharedSshSessionManager;
use super::sftp_ops::{exec, sh_quote};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Engine {
    Docker,
    Podman,
}

impl Engine {
    pub fn command(self) -> &'static str {
        match self {
            Engine::Docker => "docker",
            Engine::Podman => "podman",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Engine::Docker => "Docker",
            Engine::Podman => "Podman",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Container {
    pub name: String,
    pub image: String,
    /// As the engine words it: "Up 3 hours (healthy)", "Exited (0) 2 days ago".
    pub status: String,
    pub ports: String,
}

impl Container {
    pub fn running(&self) -> bool {
        self.status.starts_with("Up")
    }

    /// Also while it crash-loops: that is when stopping it matters most.
    pub fn can_stop(&self) -> bool {
        self.running() || self.status.starts_with("Restarting")
    }

    pub fn unhealthy(&self) -> bool {
        self.status.contains("(unhealthy)") || self.status.starts_with("Restarting")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Start,
    Stop,
    Restart,
}

impl Action {
    fn command(self) -> &'static str {
        match self {
            Action::Start => "start",
            Action::Stop => "stop",
            Action::Restart => "restart",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Listing {
    NotInstalled,
    Containers(Engine, Vec<Container>),
}

const NO_ENGINE: &str = "__AZ_NO_ENGINE__";
const ENGINE: &str = "__AZ_ENGINE__";

/// `exec` reports status 0 when the channel closes without one.
const DROPPED: &str = "The connection closed before the server answered. Try again.";

// A command run without a login shell can miss the last two.
const PATHS: &str = "PATH=\"$PATH:/usr/local/bin:/snap/bin\"";

/// Wrapped in `sh -c` because the login shell may be fish.
pub fn list_command() -> String {
    let script = format!(
        "{PATHS}; for e in docker podman; do if command -v $e >/dev/null 2>&1; then echo {ENGINE}$e; exec $e ps -a --format '{{{{.Names}}}}\t{{{{.Image}}}}\t{{{{.Status}}}}\t{{{{.Ports}}}}'; fi; done; echo {NO_ENGINE}"
    );
    format!("sh -c {}", sh_quote(&script))
}

/// Keeps one entry per published port: engines list IPv4 and IPv6 apart.
fn short_ports(ports: &str) -> String {
    let mut seen: Vec<String> = Vec::new();
    for part in ports.split(", ").filter(|p| p.contains("->")) {
        let part = part
            .trim_start_matches("0.0.0.0:")
            .trim_start_matches("[::]:")
            .trim_start_matches(":::")
            .trim_end_matches("/tcp")
            .replace("->", " → ");
        if !seen.contains(&part) {
            seen.push(part);
        }
    }
    seen.join(", ")
}

pub fn parse_list(out: &str) -> Listing {
    let mut engine = None;
    let mut list = Vec::new();
    for line in out.lines() {
        if let Some(name) = line.strip_prefix(ENGINE) {
            engine = Some(match name.trim() {
                "podman" => Engine::Podman,
                _ => Engine::Docker,
            });
            continue;
        }
        let mut f = line.split('\t');
        let (Some(name), Some(image), Some(status)) = (f.next(), f.next(), f.next()) else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        list.push(Container {
            // Linked containers list every alias.
            name: name.split(',').next().unwrap_or(name).to_string(),
            image: image.to_string(),
            status: status.trim().to_string(),
            ports: short_ports(f.next().unwrap_or("")),
        });
    }
    let Some(engine) = engine else {
        return Listing::NotInstalled;
    };
    list.sort_by(|a, b| b.running().cmp(&a.running()).then(a.name.cmp(&b.name)));
    Listing::Containers(engine, list)
}

fn explain(engine: Engine, err: &str) -> String {
    let lower = err.to_lowercase();
    if engine == Engine::Docker && lower.contains("permission denied") {
        return format!(
            "This user may not talk to {0}. Add it to the docker group on the server (sudo usermod -aG docker <user>, then reconnect), or connect with a user that can run {1}.",
            engine.label(),
            engine.command()
        );
    }
    if lower.contains("cannot connect to the docker daemon")
        || lower.contains("failed to connect to the docker api")
    {
        return "Docker is installed, but its service isn't running on this server.".into();
    }
    err.lines()
        .map(str::trim)
        .rfind(|l| !l.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("{} gave no reason", engine.label()))
}

pub async fn list(manager: &SharedSshSessionManager, sid: &str) -> anyhow::Result<Listing> {
    let (status, out, err) = exec(manager, sid, &list_command()).await?;
    let listing = parse_list(&out);
    if status != 0 {
        if let Listing::Containers(engine, _) = listing {
            anyhow::bail!(explain(engine, &err));
        }
        anyhow::bail!(err.trim().to_string());
    }
    if listing == Listing::NotInstalled && !out.contains(NO_ENGINE) {
        anyhow::bail!(DROPPED);
    }
    Ok(listing)
}

pub fn action_command(engine: Engine, name: &str, action: Action) -> String {
    let script = format!(
        "{PATHS}; exec {} {} {}",
        engine.command(),
        action.command(),
        sh_quote(name)
    );
    format!("sh -c {}", sh_quote(&script))
}

pub async fn act(
    manager: &SharedSshSessionManager,
    sid: &str,
    engine: Engine,
    name: &str,
    action: Action,
) -> anyhow::Result<()> {
    let (status, out, err) = exec(manager, sid, &action_command(engine, name, action)).await?;
    if status != 0 {
        anyhow::bail!(explain(engine, &err));
    }
    // Both engines print the container once it is done.
    if out.trim().is_empty() {
        anyhow::bail!(DROPPED);
    }
    Ok(())
}

/// The line that opens a shell in the container: bash when the image has
/// it, sh otherwise. The leading space keeps it out of shell history.
pub fn shell_line(engine: Engine, name: &str) -> String {
    format!(
        " {} exec -it {} sh -c 'if command -v bash >/dev/null 2>&1; then exec bash; else exec sh; fi'",
        engine.command(),
        sh_quote(name)
    )
}

pub fn logs_line(engine: Engine, name: &str) -> String {
    format!(
        " {} logs --tail 200 -f {}",
        engine.command(),
        sh_quote(name)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const OUT: &str = "__AZ_ENGINE__docker\n\
        old-job\tbusybox\tExited (0) 2 days ago\t\n\
        web\tnginx:1.29\tUp 3 hours (healthy)\t0.0.0.0:80->80/tcp, [::]:80->80/tcp, 443/tcp\n\
        db\tpostgres:18\tUp 3 hours (unhealthy)\t127.0.0.1:5432->5432/tcp\n";

    #[test]
    fn running_first_with_short_ports() {
        let Listing::Containers(engine, l) = parse_list(OUT) else {
            panic!("no containers");
        };
        assert_eq!(engine, Engine::Docker);
        let names: Vec<_> = l.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["db", "web", "old-job"]);
        assert_eq!(l[1].ports, "80 → 80");
        assert_eq!(l[0].ports, "127.0.0.1:5432 → 5432");
        assert!(l[0].unhealthy() && !l[1].unhealthy());
        assert!(!l[2].running());
    }

    #[test]
    fn no_engine_and_no_containers_are_different() {
        assert_eq!(parse_list("__AZ_NO_ENGINE__\n"), Listing::NotInstalled);
        assert_eq!(
            parse_list("__AZ_ENGINE__podman\n"),
            Listing::Containers(Engine::Podman, vec![])
        );
    }

    #[test]
    fn errors_say_what_to_do() {
        let denied = "permission denied while trying to connect to the docker API at unix:///var/run/docker.sock";
        assert!(explain(Engine::Docker, denied).contains("docker group"));
        assert!(!explain(Engine::Podman, denied).contains("docker group"));
        let down = "Cannot connect to the Docker daemon at unix:///var/run/docker.sock. Is the docker daemon running?";
        assert!(explain(Engine::Docker, down).contains("isn't running"));
        assert_eq!(
            explain(Engine::Podman, "x\nno such container\n\n"),
            "no such container"
        );
    }

    /// Runs the real scripts against a stand-in `docker`, so the quoting is
    /// checked by a shell and not by eye.
    #[cfg(unix)]
    #[test]
    fn commands_survive_the_shell() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let docker = dir.path().join("docker");
        std::fs::write(&docker, "#!/bin/sh\nprintf '%s|' \"$@\"\n").unwrap();
        std::fs::set_permissions(&docker, std::fs::Permissions::from_mode(0o755)).unwrap();
        let run = |cmd: &str| {
            let out = std::process::Command::new("sh")
                .arg("-c")
                .arg(cmd)
                .env(
                    "PATH",
                    format!("{}:/usr/bin:/bin", dir.path().to_string_lossy()),
                )
                .output()
                .unwrap();
            String::from_utf8(out.stdout).unwrap()
        };
        assert_eq!(
            run(&list_command()),
            "__AZ_ENGINE__docker\nps|-a|--format|{{.Names}}\t{{.Image}}\t{{.Status}}\t{{.Ports}}|"
        );
        assert_eq!(
            run(&action_command(Engine::Docker, "it's", Action::Restart)),
            "restart|it's|"
        );
        assert_eq!(
            run(&logs_line(Engine::Docker, "web")),
            "logs|--tail|200|-f|web|"
        );
        assert!(run(&shell_line(Engine::Docker, "a b")).starts_with("exec|-it|a b|sh|-c|if "));
    }
}
