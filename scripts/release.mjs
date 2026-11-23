#!/usr/bin/env node
// Keep the app version in sync across package.json, Cargo.toml (workspace),
// Cargo.lock and src-tauri/tauri.conf.json, then commit, tag and push.
//
//   pnpm release 0.2.0 [--notes "What changed"] [--no-push]
//   pnpm release check [v0.2.0]     # verify the files agree (and match a tag)
import { execFileSync } from "node:child_process";
import { readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const file = (rel) => join(root, rel);
const git = (...args) => execFileSync("git", args, { cwd: root, encoding: "utf8" }).trim();
const fail = (msg) => {
  console.error(`error: ${msg}`);
  process.exit(1);
};

const WORKSPACE_CRATES = ["disk-usage-explorer", "disk-scanner", "disk-agent"];
const CARGO_VERSION = /(\[workspace\.package\][^[]*?\nversion\s*=\s*")([^"]+)(")/;
const lockVersion = (name) => new RegExp(`(\\nname = "${name}"\\nversion = ")([^"]+)(")`);

function readVersions() {
  const cargoLock = readFileSync(file("Cargo.lock"), "utf8");
  const versions = {
    "package.json": JSON.parse(readFileSync(file("package.json"), "utf8")).version,
    "src-tauri/tauri.conf.json": JSON.parse(readFileSync(file("src-tauri/tauri.conf.json"), "utf8")).version,
    "Cargo.toml": readFileSync(file("Cargo.toml"), "utf8").match(CARGO_VERSION)?.[2],
  };
  for (const name of WORKSPACE_CRATES) {
    versions[`Cargo.lock (${name})`] = cargoLock.match(lockVersion(name))?.[2];
  }
  return versions;
}

function check(tag) {
  const versions = readVersions();
  const distinct = new Set(Object.values(versions));
  if (distinct.size !== 1 || distinct.has(undefined)) {
    for (const [where, v] of Object.entries(versions)) console.error(`  ${where}: ${v}`);
    fail("versions are out of sync");
  }
  const [version] = distinct;
  if (tag && tag !== `v${version}`) fail(`tag ${tag} does not match app version ${version}`);
  console.log(version);
}

function replaceIn(rel, pattern, version) {
  const text = readFileSync(file(rel), "utf8");
  if (!pattern.test(text)) fail(`could not find the version in ${rel}`);
  writeFileSync(file(rel), text.replace(pattern, `$1${version}$3`));
}

function bump(version, { notes, push }) {
  if (!/^\d+\.\d+\.\d+$/.test(version)) fail(`"${version}" is not a plain X.Y.Z version`);
  const tag = `v${version}`;
  if (git("status", "--porcelain")) fail("the working tree has uncommitted changes");
  if (git("tag", "-l", tag)) fail(`tag ${tag} already exists`);
  const current = readVersions()["package.json"];
  const newer = version.split(".").map(Number);
  const older = current.split(".").map(Number);
  const cmp = newer.map((n, i) => n - older[i]).find((d) => d !== 0) ?? 0;
  if (cmp <= 0) fail(`${version} is not newer than the current ${current}`);

  replaceIn("package.json", /("version":\s*")([^"]+)(")/, version);
  replaceIn("src-tauri/tauri.conf.json", /("version":\s*")([^"]+)(")/, version);
  replaceIn("Cargo.toml", CARGO_VERSION, version);
  for (const name of WORKSPACE_CRATES) replaceIn("Cargo.lock", lockVersion(name), version);
  check();

  git("add", "package.json", "src-tauri/tauri.conf.json", "Cargo.toml", "Cargo.lock");
  git("commit", "-m", `Release ${tag}`);
  git("tag", "-a", tag, "-m", notes ?? `Disk Usage Explorer ${version}`);
  console.log(`Committed and tagged ${tag}.`);
  if (!push) {
    console.log(`Push when ready: git push --atomic origin HEAD refs/tags/${tag}`);
    return;
  }
  execFileSync("git", ["push", "--atomic", "origin", "HEAD", `refs/tags/${tag}`], { cwd: root, stdio: "inherit" });
  console.log(`Pushed. The Release workflow now builds ${tag}.`);
}

const args = process.argv.slice(2);
if (args[0] === "check") {
  check(args[1]);
} else if (args[0]) {
  const notesAt = args.indexOf("--notes");
  bump(args[0], {
    notes: notesAt === -1 ? undefined : args[notesAt + 1],
    push: !args.includes("--no-push"),
  });
} else {
  fail("usage: pnpm release <X.Y.Z> [--notes <text>] [--no-push] | pnpm release check [vX.Y.Z]");
}
