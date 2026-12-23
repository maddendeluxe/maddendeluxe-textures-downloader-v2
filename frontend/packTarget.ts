// The PenguinScreen2 install target (see src-tauri/src/commands/pack_target.rs).
//
// The PCSX2 target puts the pack's whole game folder at <textures>/<SLUS>. The
// PenguinScreen2 target installs one release of the pack (a tag, main, or a commit) as ONE folder,
// <textures>/<SLUS>/replacements/<base>--v<version>/, and keeps the pack's other files
// (MODS, alternates, JSGME) in <textures>/<SLUS>/<base>/.

/** Which pack to install or sync for PenguinScreen2; null means the PCSX2 target. */
export interface PackTarget {
  base: string;
  gitRef: string;
}

/** What a launcher asked for on the command line. */
export interface LaunchRequest {
  target: string;
  texturesDir: string;
  pack: PackTarget;
}

/** What a PenguinScreen2 install put where. */
export interface PackInstallResult {
  folder: string;
  folderPath: string;
  commitSha: string;
  version: string;
}

/**
 * The base for a release, as base_for_ref in pack_target.rs reads it: the repository's base and
 * the tag's version number with its dots as dashes (v0.6.1-beta -> madden09deluxe-0-6-1), the name
 * a PenguinScreen2 profile asks for. null for main, for a commit (7 to 40 hex digits, as
 * is_commit_ref reads it) and for a tag that is not a version number.
 */
export function baseForRef(ref: string, repoBase: string): string | null {
  if (/^[0-9a-fA-F]{7,40}$/.test(ref)) return null;
  const m = ref.replace(/^[vV]/, "").match(/^[0-9]+(?:\.[0-9]+)*/);
  return m ? `${repoBase}-${m[0].replace(/\./g, "-")}` : null;
}

/** The newest of the tags whose names are version numbers, or null. */
export function newestVersionTag(tags: string[]): string | null {
  const num = (t: string) => (t.replace(/^[vV]/, "").match(/^[0-9]+(?:\.[0-9]+)*/)?.[0] ?? "").split(".").filter(Boolean).map(Number);
  let best: string | null = null;
  for (const t of tags) {
    const n = num(t);
    if (n.length === 0) continue;
    if (best === null) {
      best = t;
      continue;
    }
    const b = num(best);
    for (let i = 0; i < Math.max(n.length, b.length); i++) {
      const d = (n[i] ?? 0) - (b[i] ?? 0);
      if (d !== 0) {
        if (d > 0) best = t;
        break;
      }
    }
  }
  return best;
}

/**
 * The base for the player's choice of release: read from a version tag; for main (or a tag that
 * is not a version number) the newest version tag's, since main carries the newest release's
 * textures; the repository's own base only when no tag is known (the release list could not be
 * read).
 */
export function baseForChoice(ref: string, tags: string[], repoBase: string): string {
  const newest = newestVersionTag(tags);
  return baseForRef(ref, repoBase) ?? (newest ? baseForRef(newest, repoBase) : null) ?? repoBase;
}
