// OpenThrottle's extension for one Pi run, loaded with `-e` (crates/agents/src/pi/mod.rs). Pi has no
// flag for anything it does; what to do is JSON in OT_PI_RUN:
//   mcpServers  the run's MCP servers, as entries of Pi's mcp.json, secrets as ${VAR} references
//   roots       when set, `edit` and `write` work only inside these folders and the cwd
//   allowedCommands  when set, `bash` runs only a command these entries allow, by OT's own matcher
//   guardCommand when set, each of guardTools is first put to this command (`ot hook
//                pre-tool-use`, the unattended-run guard's hook form, plan 01a28f12): exit 2 refuses
//                the call with its stderr as the reason
// Anything thrown while it loads makes Pi exit, so a run never goes on without it.
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";

// `target` with every symlink resolved, as far down as it exists.
function real(target) {
  try {
    return fs.realpathSync(target);
  } catch {
    // A dangling symlink would be written through.
    if (fs.lstatSync(target, { throwIfNoEntry: false })?.isSymbolicLink()) return undefined;
    const parent = path.dirname(target);
    if (parent === target) return target;
    const above = real(parent);
    return above === undefined ? undefined : path.join(above, path.basename(target));
  }
}

// OT's allowed-command matcher, rule for rule the same as `command_matches` in
// crates/automation/src/command.rs (a test in crates/agents/src/pi/tests.rs runs both on one list).
// An entry is literal words, optionally followed by a last word `*`, which also matches the bare
// command. A compound command is split at `&&`, `||`, `;`, `|`, `&` and line breaks outside quotes,
// and every part must match. A substitution, a file redirection or an unclosed quote never matches.
// Strings are walked by code point, and a blank is Unicode White_Space, as Rust's `char` does.
const isBlank = (c) => /^\p{White_Space}$/u.test(c);

function trimBlanks(text) {
  const chars = Array.from(text);
  let start = 0;
  let end = chars.length;
  while (start < end && isBlank(chars[start])) start += 1;
  while (end > start && isBlank(chars[end - 1])) end -= 1;
  return chars.slice(start, end).join("");
}

// The simple commands of `command`, or null when it cannot be trusted.
function splitCommand(command) {
  const chars = Array.from(command);
  const parts = [];
  let current = "";
  let single = false;
  let double = false;
  for (let i = 0; i < chars.length; i += 1) {
    const c = chars[i];
    const next = chars[i + 1];
    if (single) {
      single = c !== "'";
      current += c;
      continue;
    }
    if (c === "\\") {
      current += c;
      if (next !== undefined) {
        current += next;
        i += 1;
      }
    } else if (c === "`") {
      return null;
    } else if (c === "$" && next === "(") {
      return null;
    } else if (c === '"') {
      double = !double;
      current += c;
    } else if (double) {
      current += c;
    } else if (c === "'") {
      single = true;
      current += c;
    } else if (c === "<") {
      return null;
    } else if (c === ">") {
      // Only a file-descriptor duplication such as `2>&1` or `>&2` writes no file.
      const fd = chars[i + 2];
      if (next !== "&" || fd === undefined || !/^[0-9]$/.test(fd)) return null;
      current += c + "&" + fd;
      i += 2;
    } else if (c === ";" || c === "\n" || c === "\r" || c === "&" || c === "|") {
      parts.push(current);
      current = "";
      if ((c === "&" && next === "&") || (c === "|" && next === "|")) i += 1;
    } else {
      current += c;
    }
  }
  if (single || double) return null;
  parts.push(current);
  return parts.map(trimBlanks).filter((part) => part !== "");
}

// The words of one simple command as written, or null when a quote is not closed.
function wordsOf(part) {
  const words = [];
  let word = "";
  let quote = null;
  let escaped = false;
  for (const c of part) {
    if (escaped) {
      word += c;
      escaped = false;
    } else if (quote !== null && c === quote) {
      quote = null;
      word += c;
    } else if (c === "\\" && quote !== "'") {
      escaped = true;
      word += c;
    } else if (quote !== null) {
      word += c;
    } else if (c === "'" || c === '"') {
      quote = c;
      word += c;
    } else if (isBlank(c)) {
      if (word !== "") words.push(word);
      word = "";
    } else {
      word += c;
    }
  }
  if (quote !== null) return null;
  if (word !== "") words.push(word);
  return words;
}

function entryMatches(entry, part) {
  const words = wordsOf(part);
  if (words === null) return false;
  const command = words.join(" ");
  const stem = entry.endsWith(" *") ? entry.slice(0, -2) : "";
  if (stem === "") return command === entry;
  return command === stem || (command.startsWith(stem) && command.slice(stem.length).startsWith(" "));
}

export function commandMatches(entries, command) {
  const parts = splitCommand(command);
  return (
    parts !== null &&
    parts.length > 0 &&
    parts.every((part) => entries.some((entry) => entryMatches(entry, part)))
  );
}

function refuse(reason) {
  return { block: true, reason: `OpenThrottle refused this call: ${reason}` };
}

// The guard's verdict on one call: undefined to let it run, or Pi's refusal. Anything but a clean
// allow (exit 0) or refusal (exit 2) refuses too: the run asked for the guard.
export function guardVerdict(command, toolName, input, cwd) {
  const payload = JSON.stringify({ tool_name: toolName, tool_input: input ?? {}, cwd });
  const out = spawnSync("/bin/sh", ["-c", command], { input: payload, encoding: "utf8" });
  if (out.status === 0) return undefined;
  const said = (out.stderr ?? "").trim();
  if (out.status === 2 && said !== "") return { block: true, reason: said };
  return refuse(`the guard could not judge this call (${out.error?.message ?? `exit ${out.status}`})`);
}

export default function (pi) {
  const run = JSON.parse(process.env.OT_PI_RUN);
  for (const [name, config] of Object.entries(run.mcpServers ?? {})) {
    pi.registerMcpServer(name, config);
  }
  if (typeof run.guardCommand === "string") {
    const tools = new Set(run.guardTools ?? []);
    pi.on("tool_call", (event) => {
      if (!tools.has(event.toolName)) return undefined;
      return guardVerdict(run.guardCommand, event.toolName, event.input, process.cwd());
    });
  }
  const allowed = run.allowedCommands;
  if (Array.isArray(allowed)) {
    pi.on("tool_call", (event) => {
      if (event.toolName !== "bash") return undefined;
      const command = event.input?.command;
      if (typeof command === "string" && commandMatches(allowed, command)) return undefined;
      const list = allowed.map((entry) => `\`${entry}\``).join(", ");
      return refuse(`this run may only run these shell commands: ${list}`);
    });
  }
  if (!run.roots) return;
  const roots = [process.cwd(), ...run.roots].map(real).filter((root) => root !== undefined);
  pi.on("tool_call", (event) => {
    if (event.toolName !== "edit" && event.toolName !== "write") return undefined;
    const given = event.input?.path;
    // `~`, `@` and `file:` have meanings of their own in Pi's path handling.
    if (typeof given !== "string" || /^([~@]|file:)/i.test(given)) {
      return refuse("give a plain path inside the working directory");
    }
    const target = real(path.resolve(process.cwd(), given));
    const inside = roots.some(
      (root) => target !== undefined && (target === root || target.startsWith(root + path.sep)),
    );
    if (!inside) return refuse(`${given} is outside the folders this run may edit`);
    // Git runs what is in .git (hooks, config): writing there is running a command. The macOS
    // file system ignores case.
    if (target.split(path.sep).some((part) => part.toLowerCase() === ".git")) {
      return refuse(`${given} is inside a .git folder`);
    }
    // The checked path is the one Pi uses.
    event.input.path = target;
    return undefined;
  });
}
