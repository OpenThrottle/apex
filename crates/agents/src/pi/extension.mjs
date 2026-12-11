// OpenThrottle's extension for one Pi run, loaded with `-e` (crates/agents/src/pi/mod.rs). Pi has no
// flag for either thing it does; what to do is JSON in OT_PI_RUN:
//   mcpServers  the run's MCP servers, as entries of Pi's mcp.json, secrets as ${VAR} references
//   roots       when set, `edit` and `write` work only inside these folders and the cwd
// Anything thrown while it loads makes Pi exit, so a run never goes on without it.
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

function refuse(reason) {
  return { block: true, reason: `OpenThrottle refused this call: ${reason}` };
}

export default function (pi) {
  const run = JSON.parse(process.env.OT_PI_RUN);
  for (const [name, config] of Object.entries(run.mcpServers ?? {})) {
    pi.registerMcpServer(name, config);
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
