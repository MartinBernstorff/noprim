//! `--show-completion` and `--install-completion`, as Typer implements them: the shell
//! is detected the way `shellingham` does, from the process's ancestors.
use core::fmt::Write as _;
use std::collections::BTreeMap;
use std::env;
use std::fs::{OpenOptions, create_dir_all, read, read_to_string, write as write_file};
use std::io::{Error as IoError, Write as _};
use std::path::{Path, PathBuf};
use std::process::{self, Command, ExitStatus};

/// The process names `shellingham` recognises as shells.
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

/// How many ancestors `shellingham` looks at.
const MAX_DEPTH: u8 = 10;

/// The lowercased last component of a `/`-separated path.
fn basename(path: &str) -> String {
    path.rsplit('/').next().unwrap_or(path).to_lowercase()
}

/// Ancestors of this process, starting with itself, as (args) — `/proc` first, `ps`
/// as the fallback, ten deep.
fn process_parents() -> Option<Vec<Vec<String>>> {
    if Path::new("/proc").is_dir() {
        proc_parents()
    } else {
        ps_parents()
    }
}

/// The ancestors as `/proc` describes them.
fn proc_parents() -> Option<Vec<Vec<String>>> {
    let mut chain = Vec::new();
    let mut pid = process::id().to_string();
    for _ in 0..MAX_DEPTH {
        let Ok(cmdline) = read(format!("/proc/{pid}/cmdline")) else {
            break;
        };
        let Ok(stat) = read_to_string(format!("/proc/{pid}/stat")) else {
            break;
        };
        let args: Vec<String> = cmdline
            .split(|byte| *byte == 0)
            .filter(|arg| !arg.is_empty())
            .map(|arg| String::from_utf8_lossy(arg).into_owned())
            .collect();
        chain.push(args);
        let (_, after) = stat.rsplit_once(')')?;
        after.split_whitespace().nth(1)?.clone_into(&mut pid);
    }
    Some(chain)
}

/// The ancestors as `ps` lists them.
fn ps_parents() -> Option<Vec<Vec<String>>> {
    let output = Command::new("ps")
        .args(["-ww", "-o", "pid=", "-o", "ppid=", "-o", "args="])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let mut mapping = BTreeMap::new();
    for line in text.split('\n') {
        let mut parts = line.trim().splitn(3, char::is_whitespace);
        let (Some(pid), Some(parent), Some(command)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let args: Vec<String> = command
            .trim_start()
            .split(' ')
            .map(|arg| arg.trim().to_owned())
            .collect();
        let _replaced: Option<(String, Vec<String>)> =
            mapping.insert(pid.to_owned(), (parent.trim().to_owned(), args));
    }
    let mut chain = Vec::new();
    let mut pid = process::id().to_string();
    for _ in 0..MAX_DEPTH {
        let Some((parent, args)) = mapping.get(&pid) else {
            break;
        };
        chain.push(args.clone());
        parent.clone_into(&mut pid);
    }
    Some(chain)
}

/// The shell one ancestor's arguments name, if they name one.
fn shell_of(args: &[String], login_shell: Option<&str>) -> Option<String> {
    let (command, mut rest) = args.split_first()?;
    if let Some(login) = command.strip_prefix('-') {
        let shell = login_shell
            .filter(|shell| !shell.is_empty())
            .unwrap_or(login);
        return Some(basename(shell));
    }
    let mut name = basename(command);
    if name == "rosetta" || name.starts_with("qemu-") {
        let (emulated, tail) = rest.split_first()?;
        name = basename(emulated);
        rest = tail;
    }
    if SHELL_NAMES.contains(&name.as_str()) {
        return Some(name);
    }
    let interpreter = name.strip_prefix("python").is_some_and(|version| {
        version
            .chars()
            .all(|character| character.is_ascii_digit() || character == '.')
    });
    let xonsh = interpreter
        && rest
            .iter()
            .any(|arg| basename(arg) == "xonsh" && Path::new(arg).is_file());
    xonsh.then(|| "xonsh".into())
}

/// `shellingham.detect_shell()[0]`, or None where it raises.
#[must_use]
pub fn detect_shell(login_shell: Option<&str>) -> Option<String> {
    process_parents()?
        .iter()
        .find_map(|args| shell_of(args, login_shell))
}

/// Typer's bash completion script template.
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

/// Typer's zsh completion script template.
const ZSH: &str = r#"
#compdef %(prog_name)s

%(complete_func)s() {
  eval $(env _TYPER_COMPLETE_ARGS="${words[1,$CURRENT]}" %(autocomplete_var)s=complete_zsh %(prog_name)s)
}

compdef %(complete_func)s %(prog_name)s
"#;

/// Typer's fish completion script template.
const FISH: &str = r#"complete --command %(prog_name)s --no-files --arguments "(env %(autocomplete_var)s=complete_fish _TYPER_COMPLETE_FISH_ACTION=get-args _TYPER_COMPLETE_ARGS=(commandline -cp) %(prog_name)s)" --condition "env %(autocomplete_var)s=complete_fish _TYPER_COMPLETE_FISH_ACTION=is-args _TYPER_COMPLETE_ARGS=(commandline -cp) %(prog_name)s""#;

/// Typer's PowerShell completion script template.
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

/// The name of the environment variable a completion script sets for `prog_name`.
#[must_use]
pub fn complete_var(prog_name: &str) -> String {
    format!("_{}_COMPLETE", prog_name.replace('-', "_").to_uppercase())
}

/// `get_completion_script`.
///
/// # Errors
///
/// The "not supported" message, for a shell Typer has no script for.
pub fn script(prog_name: &str, shell: &str) -> Result<String, String> {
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
        .filter(|character| character.is_ascii_alphanumeric() || *character == '_')
        .collect();
    Ok(template
        .replace("%(complete_func)s", &format!("_{cf_name}_completion"))
        .replace("%(prog_name)s", prog_name)
        .replace("%(autocomplete_var)s", &complete_var(prog_name))
        .trim()
        .to_owned())
}

/// The user's home directory, as `Path.home()` reads `HOME`.
fn home() -> PathBuf {
    PathBuf::from(env::var_os("HOME").unwrap_or_default())
}

/// Writes `contents` to `path`, creating its parent directories first.
fn write_creating_parent(path: &Path, contents: &str) -> Result<(), IoError> {
    if let Some(parent) = path.parent() {
        create_dir_all(parent)?;
    }
    write_file(path, contents)
}

/// `install_bash`: sources the script from `~/.bashrc`.
fn install_bash(prog_name: &str) -> Result<PathBuf, IoError> {
    let completion_path = home()
        .join(".bash_completions")
        .join(format!("{prog_name}.sh"));
    let rc_path = home().join(".bashrc");
    let mut bashrc = read_to_string(&rc_path).unwrap_or_default();
    let line = format!("source '{}'", completion_path.display());
    if !bashrc.contains(&line) {
        write!(bashrc, "\n{line}").unwrap_or_default();
    }
    bashrc.push('\n');
    write_file(&rc_path, bashrc)?;
    write_creating_parent(
        &completion_path,
        &script(prog_name, "bash").unwrap_or_default(),
    )?;
    Ok(completion_path)
}

/// `install_zsh`: enables `compinit` in `~/.zshrc` and writes the script to `~/.zfunc`.
fn install_zsh(prog_name: &str) -> Result<PathBuf, IoError> {
    let zshrc = home().join(".zshrc");
    let mut content = read_to_string(&zshrc).unwrap_or_default();
    let completion_line = "fpath+=~/.zfunc; autoload -Uz compinit; compinit";
    if !content.contains(completion_line) {
        write!(content, "\n{completion_line}\n").unwrap_or_default();
    }
    if !content.contains("zstyle") {
        content.push_str("\nzstyle ':completion:*' menu select\n");
    }
    write_file(&zshrc, format!("{}\n", content.trim()))?;
    let path = home().join(format!(".zfunc/_{prog_name}"));
    write_creating_parent(&path, &script(prog_name, "zsh").unwrap_or_default())?;
    Ok(path)
}

/// `install_fish`: writes the script to fish's completions directory.
fn install_fish(prog_name: &str) -> Result<PathBuf, IoError> {
    let path = home().join(format!(".config/fish/completions/{prog_name}.fish"));
    let contents = format!("{}\n", script(prog_name, "fish").unwrap_or_default());
    write_creating_parent(&path, &contents)?;
    Ok(path)
}

/// `install_powershell`: appends the script to the shell's `$profile`.
fn install_powershell(prog_name: &str, shell: &str) -> Result<PathBuf, IoError> {
    // Typer ignores whether relaxing the execution policy worked.
    let _policy: Result<ExitStatus, IoError> = Command::new(shell)
        .args([
            "-Command",
            "Set-ExecutionPolicy",
            "Unrestricted",
            "-Scope",
            "CurrentUser",
        ])
        .status();
    let output = Command::new(shell)
        .args(["-NoProfile", "-Command", "echo", "$profile"])
        .output()?;
    let path = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim());
    if let Some(parent) = path.parent() {
        create_dir_all(parent)?;
    }
    let mut file = OpenOptions::new().create(true).append(true).open(&path)?;
    file.write_all(format!("{}\n", script(prog_name, shell).unwrap_or_default()).as_bytes())?;
    Ok(path)
}

/// What `install` did: the shell and the path written, or the stdout message for a
/// shell it cannot install into.
pub type Installed = Result<(String, PathBuf), String>;

/// `install()`.
///
/// # Errors
///
/// Any I/O error writing the script or the shell's configuration.
pub fn install(prog_name: &str, shell: Option<String>) -> Result<Installed, IoError> {
    let Some(name) = shell else {
        return Ok(Err("Shell None is not supported.".into()));
    };
    let path = match name.as_str() {
        "bash" => install_bash(prog_name)?,
        "zsh" => install_zsh(prog_name)?,
        "fish" => install_fish(prog_name)?,
        "powershell" | "pwsh" => install_powershell(prog_name, &name)?,
        other => return Ok(Err(format!("Shell {other} is not supported."))),
    };
    Ok(Ok((name, path)))
}
