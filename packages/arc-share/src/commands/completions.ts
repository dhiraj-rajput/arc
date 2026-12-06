import { EXIT_CODES, type ExitCode } from "../runtime.js";
import type { Invocation } from "./context.js";

const COMMANDS = [
  "send",
  "get",
  "recv",
  "whoami",
  "pair",
  "contacts",
  "offers",
  "verify",
  "history",
  "pause",
  "resume",
  "cancel",
  "doctor",
  "daemon",
  "config",
  "games",
  "completions",
  "update",
];

const FLAGS = [
  "--to",
  "--note",
  "--wait",
  "--out",
  "--json",
  "--no-color",
  "--no-tui",
  "--lan-only",
  "--force-relay",
  "--relay-url",
  "--limit",
  "--search",
  "--follow",
  "--help",
  "--version",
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
complete -o filenames -F _arc arc
`;
}

function zsh(): string {
  return `#compdef arc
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
compdef _arc arc
`;
}

function fish(): string {
  const lines = [
    "complete -c arc -f",
    `complete -c arc -n '__fish_use_subcommand' -a '${COMMANDS.join(" ")}'`,
    `complete -c arc -n '__fish_seen_subcommand_from daemon' -a '${DAEMON_ACTIONS.join(" ")}'`,
    `complete -c arc -l to -x -a '(arc __complete contacts 2>/dev/null)'`,
    ...FLAGS.filter((flag) => flag !== "--to").map((flag) => `complete -c arc -l ${flag.slice(2)}`),
  ];
  return `${lines.join("\n")}\n`;
}

function powershell(): string {
  return `Register-ArgumentCompleter -Native -CommandName arc -ScriptBlock {
  param($wordToComplete, $commandAst, $cursorPosition)
  $words = $commandAst.CommandElements | ForEach-Object { $_.ToString() }
  $choices = if ($words.Count -le 2) { '${COMMANDS.join("','")}' -split "','" }
    elseif ($words[1] -eq 'daemon') { '${DAEMON_ACTIONS.join("','")}' -split "','" }
    else { '${FLAGS.join("','")}' -split "','" }
  $choices | Where-Object { $_ -like "$wordToComplete*" } | ForEach-Object {
    [System.Management.Automation.CompletionResult]::new($_, $_, 'ParameterValue', $_)
  }
}
`;
}

const SCRIPTS: Record<string, () => string> = { bash, zsh, fish, powershell };

/** `arc completions <bash|zsh|fish|powershell>` prints a script to source. */
export function runCompletionsCommand(run: Invocation): ExitCode {
  const shell = run.positionals[1];
  const script = shell ? SCRIPTS[shell] : undefined;
  if (!script) {
    return run.usageError("completions needs a shell: bash, zsh, fish or powershell.");
  }
  run.stdout.write(script());
  return EXIT_CODES.OK;
}

/** `arc __complete contacts` lists contact handles for the shell scripts; it never starts the daemon. */
export async function runCompleteHelper(run: Invocation): Promise<ExitCode> {
  try {
    const client = await run.probe();
    try {
      await client.handshake(run.version);
      const result = await client.call<{ contacts: Array<{ handle: string }> }>("contacts.list");
      for (const contact of result.contacts) {
        run.stdout.write(`${contact.handle}\n`);
      }
    } finally {
      client.close();
    }
  } catch {
    // No daemon, no suggestions.
  }
  return EXIT_CODES.OK;
}
