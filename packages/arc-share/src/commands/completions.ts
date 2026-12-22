import { sanitizeTerminalText } from "../escape.js";
import type { ContactsListResult } from "../ipc-types.js";
import { EXIT_CODES, type ExitCode } from "../runtime.js";
import { type Invocation, withOptionalDaemon } from "./context.js";

const COMMANDS = [
  "send",
  "get",
  "recv",
  "whoami",
  "pair",
  "contacts",
  "offers",
  "approvals",
  "watch",
  "verify",
  "history",
  "pause",
  "resume",
  "cancel",
  "doctor",
  "benchmark",
  "daemon",
  "config",
  "games",
  "tui",
  "completions",
  "update",
];

const FLAGS = [
  "--to",
  "--note",
  "--wait",
  "--approve",
  "--clipboard",
  "--limit-rate",
  "--debounce-ms",
  "--auto",
  "--out",
  "--peer",
  "--peer-addr",
  "--port",
  "--yes",
  "--reject",
  "--ask",
  "--auto-accept",
  "--block",
  "--max-bytes",
  "--fully-trusted",
  "--device",
  "--reason",
  "--config-root",
  "--dry-run",
  "--check",
  "--registry",
  "--json",
  "--no-color",
  "--no-tui",
  "--lan-only",
  "--force-relay",
  "--relay-url",
  "--limit",
  "--search",
  "--follow",
  "--lines",
  "--help",
  "--version",
  "--workload",
  "--size-mb",
  "--small-count",
  "--runs",
  "--cc",
];

const DAEMON_ACTIONS = ["start", "stop", "status", "install", "uninstall", "logs"];

function bash(): string {
  return `_arc() {
  local cur prev
  cur="\${COMP_WORDS[COMP_CWORD]}"
  prev="\${COMP_WORDS[COMP_CWORD-1]}"
  case "$prev" in
    --to) COMPREPLY=( $(compgen -W "$(arc __complete contacts 2>/dev/null)" -- "$cur") ); return ;;
    daemon) COMPREPLY=( $(compgen -W "${DAEMON_ACTIONS.join(" ")}" -- "$cur") ); return ;;
    --out|verify|send) COMPREPLY=( $(compgen -f -- "$cur") ); return ;;
  esac
  if [ "$COMP_CWORD" -eq 1 ]; then
    COMPREPLY=( $(compgen -W "${COMMANDS.join(" ")}" -- "$cur") )
  else
    COMPREPLY=( $(compgen -W "${FLAGS.join(" ")}" -- "$cur") $(compgen -f -- "$cur") )
  fi
}
complete -o filenames -F _arc arc arcsend
`;
}

function zsh(): string {
  return `#compdef arc arcsend
_arc() {
  local -a commands flags
  commands=(${COMMANDS.join(" ")})
  flags=(${FLAGS.join(" ")})
  if (( CURRENT == 2 )); then
    compadd -a commands
  elif [[ $words[CURRENT-1] == --to ]]; then
    compadd -- \${(f)"$(arc __complete contacts 2>/dev/null)"}
  elif [[ $words[CURRENT-1] == daemon ]]; then
    compadd ${DAEMON_ACTIONS.join(" ")}
  else
    compadd -a flags
    _files
  fi
}
compdef _arc arc arcsend
`;
}

function fish(): string {
  const cmds = ["arc", "arcsend"];
  const lines: string[] = [];
  for (const cmd of cmds) {
    lines.push(
      `complete -c ${cmd} -n '__fish_use_subcommand' -f -a '${COMMANDS.join(" ")}'`,
      `complete -c ${cmd} -n '__fish_seen_subcommand_from daemon' -f -a '${DAEMON_ACTIONS.join(" ")}'`,
      `complete -c ${cmd} -l to -x -a '(arc __complete contacts 2>/dev/null)'`,
      ...FLAGS.filter((flag) => flag !== "--to").map(
        (flag) => `complete -c ${cmd} -l ${flag.slice(2)}`,
      ),
    );
  }
  return `${lines.join("\n")}\n`;
}

function powershell(): string {
  return `Register-ArgumentCompleter -Native -CommandName @('arc', 'arcsend') -ScriptBlock {
  param($wordToComplete, $commandAst, $cursorPosition)
  $words = @($commandAst.CommandElements | ForEach-Object { $_.ToString() })
  $prev = if ($wordToComplete -eq '') { $words[-1] } elseif ($words.Count -ge 2) { $words[-2] } else { '' }
  $isFirst = ($words.Count -eq 1 -and $wordToComplete -eq '') -or ($words.Count -eq 2 -and $wordToComplete -ne '')
  if ($prev -eq '--to') {
    $choices = @(arc __complete contacts 2>$null)
  } elseif ($prev -eq 'daemon') {
    $choices = '${DAEMON_ACTIONS.join("','")}' -split "','"
  } elseif ($isFirst) {
    $choices = '${COMMANDS.join("','")}' -split "','"
  } elseif ($wordToComplete -like '-*') {
    $choices = '${FLAGS.join("','")}' -split "','"
  } else {
    $choices = @(Get-ChildItem -Name -ErrorAction SilentlyContinue)
  }
  $choices | Where-Object { $_ -like "$wordToComplete*" } | ForEach-Object {
    [System.Management.Automation.CompletionResult]::new($_, $_, 'ParameterValue', $_)
  }
}
`;
}

const SCRIPTS: Readonly<Record<string, () => string>> = { bash, zsh, fish, powershell };

/** `arc completions <bash|zsh|fish|powershell>` prints a script to source. */
export function runCompletionsCommand(run: Invocation): ExitCode {
  const shell = run.positionals[1];
  const script = shell && Object.hasOwn(SCRIPTS, shell) ? SCRIPTS[shell] : undefined;
  if (!script) {
    return run.usageError("completions needs a shell: bash, zsh, fish or powershell.");
  }
  run.stdout.write(script());
  return EXIT_CODES.OK;
}

/** `arc __complete contacts` lists contact handles for the shell scripts; it never starts the daemon. */
export async function runCompleteHelper(run: Invocation): Promise<ExitCode> {
  await withOptionalDaemon(run, async (client) => {
    if (!client) {
      return;
    }
    try {
      const result = await client.call<ContactsListResult>("contacts.list");
      for (const contact of result.contacts) {
        run.stdout.write(`${sanitizeTerminalText(contact.handle)}\n`);
      }
    } catch {
      // No daemon or unavailable contacts, no suggestions.
    }
  });
  return EXIT_CODES.OK;
}
