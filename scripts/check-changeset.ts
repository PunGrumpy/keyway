const RELEASE_BRANCH = "changeset-release/main";

const USER_FACING = [
  /^apps\/keyway\/(?:src\/|package\.blood$)/u,
  /^integrations\//u,
  /^skills\//u,
  /^install\.sh$/u,
];

const TESTS = "_tests.blood";

const CHANGESET = /^\.changeset\/(?!README\.md$)[^/]+\.md$/u;

interface VersionFile {
  file: string;
  pattern: RegExp;
}

const VERSION_FILES: VersionFile[] = [
  {
    file: "apps/keyway/package.json",
    pattern: /"version":\s*"(?<version>[^"]+)"/u,
  },
  {
    file: "apps/keyway/src/version.blood",
    pattern: /pub const VERSION: str = "(?<version>[^"]+)"/u,
  },
];

const git = (...args: string[]) => {
  const result = Bun.spawnSync(["git", ...args], { stderr: "pipe" });

  if (!result.success) {
    throw new Error(
      `git ${args.join(" ")}: ${result.stderr.toString().trim()}`
    );
  }

  return result.stdout.toString();
};

const fail = (error: string, fix: string): never => {
  console.error(`Error: ${error}\nFix: ${fix}`);
  process.exit(1);
};

const base = process.argv[2] ?? "origin/main";

const headRef = process.env.GITHUB_HEAD_REF ?? "";

const branch =
  headRef === "" ? git("rev-parse", "--abbrev-ref", "HEAD").trim() : headRef;

if (branch === RELEASE_BRANCH) {
  process.exit(0);
}

const changes = git("diff", "--name-status", "--no-renames", `${base}...HEAD`)
  .split("\n")
  .filter((line) => line !== "")
  .map((line) => {
    const [status = "", file = ""] = line.split("\t");

    return { file, status };
  });

const isUserFacing = (file: string) =>
  USER_FACING.some((pattern) => pattern.test(file)) && !file.endsWith(TESTS);

const userFacing = changes.filter(({ file }) => isUserFacing(file));

const hasChangeset = changes.some(
  ({ file, status }) => status === "A" && CHANGESET.test(file)
);

if (userFacing.length > 0 && !hasChangeset) {
  fail(
    `${userFacing[0]?.file} changes what users get, and no changeset was added.`,
    "bun run changeset, or bunx changeset --empty when nothing changes for users."
  );
}

const mergeBase = git("merge-base", base, "HEAD").trim();

const versionAt = (rev: string, { file, pattern }: VersionFile) =>
  git("ls-tree", "--name-only", rev, file) === ""
    ? null
    : git("show", `${rev}:${file}`).match(pattern)?.groups?.version;

for (const versionFile of VERSION_FILES) {
  const before = versionAt(mergeBase, versionFile);
  const after = versionAt("HEAD", versionFile);

  if (before !== null && before !== after) {
    fail(
      `${versionFile.file} changes the version from ${before} to ${after}.`,
      "leave the version to the release pull request."
    );
  }
}
