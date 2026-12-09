//! `--show-completion` and `--install-completion`, as Typer implements them: the shell
//! is detected the way `shellingham` does, from the process's ancestors.
use std::path::PathBuf;

const SHELL_NAMES: [&str; 15] = [
    "sh",
    "bash",
    "dash",
    "ash",
    "csh",
    "tcsh",
    "ksh",
    "zsh",
    "fish",
    "cmd",
    "powershell",
    "pwsh",
    "elvish",
    "xonsh",
    "nu",
];

fn basename(path: &str) -> String {
    path.rsplit('/').next().unwrap_or(path).to_lowercase()
}

/// Ancestors of this process, starting with itself, as (args) — `/proc` first, `ps`
/// as the fallback, ten deep.
fn process_parents() -> Option<Vec<Vec<String>>> {
    let mut chain = Vec::new();
    let mut pid = std::process::id().to_string();
    if std::path::Path::new("/proc").is_dir() {
        for _ in 0..10 {
            let Ok(cmdline) = std::fs::read(format!("/proc/{pid}/cmdline")) else {
                break;
            };
            let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
                break;
            };
            let args: Vec<String> = cmdline
                .split(|b| *b == 0)
                .filter(|a| !a.is_empty())
                .map(|a| String::from_utf8_lossy(a).into_owned())
                .collect();
            chain.push(args);
            let after = stat.rsplit_once(')')?.1;
            pid = after.split_whitespace().nth(1)?.to_string();
        }
        return Some(chain);
    }
    let output = std::process::Command::new("ps")
        .args(["-ww", "-o", "pid=", "-o", "ppid=", "-o", "args="])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let mut mapping = std::collections::HashMap::new();
    for line in text.split('\n') {
        let mut parts = line.trim().splitn(3, char::is_whitespace);
        let (Some(p), Some(pp), Some(args)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        let args: Vec<String> = args
            .trim_start()
            .split(' ')
            .map(|a| a.trim().to_string())
            .collect();
        mapping.insert(p.to_string(), (pp.trim().to_string(), args));
    }
    for _ in 0..10 {
        let Some((ppid, args)) = mapping.get(&pid) else {
            break;
        };
        chain.push(args.clone());
        pid = ppid.clone();
    }
    Some(chain)
}

/// `shellingham.detect_shell()[0]`, or None where it raises.
pub fn detect_shell(login_shell: Option<&str>) -> Option<String> {
    for args in process_parents()? {
        let Some(cmd) = args.first() else { continue };
        if let Some(rest) = cmd.strip_prefix('-') {
            let shell = login_shell.filter(|s| !s.is_empty()).unwrap_or(rest);
            return Some(basename(shell));
        }
        let mut name = basename(cmd);
        let mut rest = &args[1..];
        if name == "rosetta" || name.starts_with("qemu-") {
            let Some(next) = rest.first() else { continue };
            name = basename(next);
            rest = &rest[1..];
        }
        if SHELL_NAMES.contains(&name.as_str()) {
            return Some(name);
        }
        let interpreter = name
            .strip_prefix("python")
            .is_some_and(|v| v.chars().all(|c| c.is_ascii_digit() || c == '.'));
        if interpreter {
            if let Some(arg) = rest
                .iter()
                .find(|a| basename(a) == "xonsh" && std::path::Path::new(a).is_file())
            {
                let _ = arg;
                return Some("xonsh".into());
            }
        }
    }
    None
}

const BASH: &str = r#"
%(complete_func)s() {
    local IFS=$'\n'
    COMPREPLY=( $( env COMP_WORDS="${COMP_WORDS[*]}" \
                   COMP_CWORD=$COMP_CWORD \
                   %(autocomplete_var)s=complete_bash $1 ) )
    return 0
}

complete -o default -F %(complete_func)s %(prog_name)s
"#;

const ZSH: &str = r#"
#compdef %(prog_name)s

%(complete_func)s() {
  eval $(env _TYPER_COMPLETE_ARGS="${words[1,$CURRENT]}" %(autocomplete_var)s=complete_zsh %(prog_name)s)
}

compdef %(complete_func)s %(prog_name)s
"#;

const FISH: &str = r#"complete --command %(prog_name)s --no-files --arguments "(env %(autocomplete_var)s=complete_fish _TYPER_COMPLETE_FISH_ACTION=get-args _TYPER_COMPLETE_ARGS=(commandline -cp) %(prog_name)s)" --condition "env %(autocomplete_var)s=complete_fish _TYPER_COMPLETE_FISH_ACTION=is-args _TYPER_COMPLETE_ARGS=(commandline -cp) %(prog_name)s""#;

const POWERSHELL: &str = r#"
Import-Module PSReadLine
Set-PSReadLineKeyHandler -Chord Tab -Function MenuComplete
$scriptblock = {
    param($wordToComplete, $commandAst, $cursorPosition)
    $Env:%(autocomplete_var)s = "complete_powershell"
    $Env:_TYPER_COMPLETE_ARGS = $commandAst.ToString()
    $Env:_TYPER_COMPLETE_WORD_TO_COMPLETE = $wordToComplete
    %(prog_name)s | ForEach-Object {
        $commandArray = $_ -Split ":::"
        $command = $commandArray[0]
        $helpString = $commandArray[1]
        [System.Management.Automation.CompletionResult]::new(
            $command, $command, 'ParameterValue', $helpString)
    }
    $Env:%(autocomplete_var)s = ""
    $Env:_TYPER_COMPLETE_ARGS = ""
    $Env:_TYPER_COMPLETE_WORD_TO_COMPLETE = ""
}
Register-ArgumentCompleter -Native -CommandName %(prog_name)s -ScriptBlock $scriptblock
"#;

pub fn complete_var(prog_name: &str) -> String {
    format!("_{}_COMPLETE", prog_name.replace('-', "_").to_uppercase())
}

/// `get_completion_script`; Err is the "not supported" message.
pub fn completion_script(prog_name: &str, shell: &str) -> Result<String, String> {
    let template = match shell {
        "bash" => BASH,
        "zsh" => ZSH,
        "fish" => FISH,
        "powershell" | "pwsh" => POWERSHELL,
        _ => return Err(format!("Shell {shell} not supported.")),
    };
    let cf_name: String = prog_name
        .replace('-', "_")
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    Ok(template
        .replace("%(complete_func)s", &format!("_{cf_name}_completion"))
        .replace("%(prog_name)s", prog_name)
        .replace("%(autocomplete_var)s", &complete_var(prog_name))
        .trim()
        .to_string())
}

fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
}

/// `install()`: Ok((shell, path)) or Err(stdout message) for an unsupported shell.
pub fn install(
    prog_name: &str,
    shell: Option<String>,
) -> std::io::Result<Result<(String, PathBuf), String>> {
    let Some(shell) = shell else {
        return Ok(Err("Shell None is not supported.".into()));
    };
    let script = |shell: &str| completion_script(prog_name, shell).unwrap_or_default();
    let path = match shell.as_str() {
        "bash" => {
            let completion_path = home()
                .join(".bash_completions")
                .join(format!("{prog_name}.sh"));
            let rc_path = home().join(".bashrc");
            let mut rc = std::fs::read_to_string(&rc_path).unwrap_or_default();
            let line = format!("source '{}'", completion_path.display());
            if !rc.contains(&line) {
                rc.push_str(&format!("\n{line}"));
            }
            rc.push('\n');
            std::fs::write(&rc_path, rc)?;
            std::fs::create_dir_all(completion_path.parent().unwrap())?;
            std::fs::write(&completion_path, script("bash"))?;
            completion_path
        }
        "zsh" => {
            let zshrc = home().join(".zshrc");
            let mut content = std::fs::read_to_string(&zshrc).unwrap_or_default();
            let completion_line = "fpath+=~/.zfunc; autoload -Uz compinit; compinit";
            if !content.contains(completion_line) {
                content.push_str(&format!("\n{completion_line}\n"));
            }
            if !content.contains("zstyle") {
                content.push_str("\nzstyle ':completion:*' menu select\n");
            }
            std::fs::write(&zshrc, format!("{}\n", content.trim()))?;
            let path = home().join(format!(".zfunc/_{prog_name}"));
            std::fs::create_dir_all(path.parent().unwrap())?;
            std::fs::write(&path, script("zsh"))?;
            path
        }
        "fish" => {
            let path = home().join(format!(".config/fish/completions/{prog_name}.fish"));
            std::fs::create_dir_all(path.parent().unwrap())?;
            std::fs::write(&path, format!("{}\n", script("fish")))?;
            path
        }
        "powershell" | "pwsh" => {
            let _ = std::process::Command::new(&shell)
                .args([
                    "-Command",
                    "Set-ExecutionPolicy",
                    "Unrestricted",
                    "-Scope",
                    "CurrentUser",
                ])
                .status();
            let output = std::process::Command::new(&shell)
                .args(["-NoProfile", "-Command", "echo", "$profile"])
                .output()?;
            let path = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim());
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            use std::io::Write;
            let mut file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)?;
            file.write_all(format!("{}\n", script(&shell)).as_bytes())?;
            path
        }
        other => return Ok(Err(format!("Shell {other} is not supported."))),
    };
    Ok(Ok((shell, path)))
}
