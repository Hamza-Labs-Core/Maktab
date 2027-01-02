/**
 * Leaves out of a build where this computer keeps the libraries. Each place in a library that can stop a
 * worker has the name of its source file in the module, and nobody needs to download the start of it.
 *
 * Cargo takes flags for the compiler from one source only, the first of these that there is:
 * CARGO_ENCODED_RUSTFLAGS, RUSTFLAGS, those of the target, those of `build`. The last two can be in the files of
 * cargo too, as a text or as a list, and cargo does not join the two kinds. So these flags are added only where
 * one of the first two is set, as in CI: then nothing else counts. In any other build the names stay.
 */
import { homedir } from "node:os";
import { isAbsolute, join, sep } from "node:path";

/** The environment for `cargo`, with these flags if nothing that somebody has set can be lost by that. */
export function withoutFolders(env = process.env, folder = process.cwd(), home = homedir()) {
  // These two count as soon as they are there, also if they are empty. Cargo splits the second one at spaces only.
  const own = env.CARGO_ENCODED_RUSTFLAGS?.split("\x1f") ?? env.RUSTFLAGS?.split(" ").map(flag => flag.trim());
  if (!own) return env;
  const set = env.CARGO_HOME || join(home, ".cargo");
  // Cargo puts the working folder before a relative one, and changes nothing else about it. The names have to
  // start with just that, so a `..` stays as well.
  const libraries = isAbsolute(set) ? set : folder + sep + set;
  const flags = [[["registry", "src"], "r"], [["git", "checkouts"], "g"]]
    .map(([parts, short]) => `--remap-path-prefix=${[libraries, ...parts].join(sep)}=${short}`);
  // The compiler takes the last name that fits. What somebody has set comes after these, so it counts.
  return { ...env, CARGO_ENCODED_RUSTFLAGS: [...flags, ...own.filter(Boolean)].join("\x1f") };
}
