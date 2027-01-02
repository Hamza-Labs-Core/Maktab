/**
 * Leaves out of a build where this computer keeps the libraries. Each place in a library that can stop a
 * worker has the name of its source file in the module, and nobody needs to download the start of it.
 *
 * Cargo takes flags for the compiler from one source only, the first of these that there is:
 * CARGO_ENCODED_RUSTFLAGS, RUSTFLAGS, those of the target, those of `build`. So these are added to the source
 * that counts already. Another one before it would end what somebody has set.
 */
import { homedir } from "node:os";
import { isAbsolute, join, sep } from "node:path";

const TARGET = "CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUSTFLAGS", BUILD = "CARGO_BUILD_RUSTFLAGS";

/** The environment and the arguments for `cargo` with these flags added. */
export function withoutFolders(env = process.env, folder = process.cwd(), home = homedir()) {
  const set = env.CARGO_HOME || join(home, ".cargo");
  // Cargo puts the working folder before a relative one, and changes nothing else about it. The names have to
  // start with just that, so a `..` stays as well.
  const libraries = isAbsolute(set) ? set : folder + sep + set;
  const flags = [[["registry", "src"], "r"], [["git", "checkouts"], "g"]]
    .map(([parts, short]) => `--remap-path-prefix=${[libraries, ...parts].join(sep)}=${short}`);
  // These two count as soon as they are there, also if they are empty.
  const general = env.CARGO_ENCODED_RUSTFLAGS?.split("\x1f") ?? env.RUSTFLAGS?.split(/\s+/);
  if (general) return { env: { ...env, CARGO_ENCODED_RUSTFLAGS: [...general.filter(Boolean), ...flags].join("\x1f") }, args: [] };
  const own = [TARGET, BUILD].find(name => env[name]?.trim());
  if (own) {
    // What is set here is split at each space. With one in the folder its name stays in the module.
    return { env: flags.some(flag => /\s/.test(flag)) ? env : { ...env, [own]: [env[own].trim(), ...flags].join(" ") }, args: [] };
  }
  // Cargo joins this list with the same one of its files. Flags for the target in such a file come before all
  // of `build`: then those count, as without this, and the names stay.
  return { env, args: ["--config", `build.rustflags=${JSON.stringify(flags)}`] };
}
