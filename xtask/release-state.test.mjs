import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";

const exec = promisify(execFile);
const script = fileURLToPath(new URL("./release-state.mjs", import.meta.url));
const version = "0.3.0";
const tag = `v${version}`;
const commit = "a".repeat(40);
const ref = `git/ref/tags/${tag}`;
const byTag = `releases/tags/${tag}`;
const publicSums = `/org/repo/releases/download/${tag}/SHA256SUMS`;
const archive = "telmoni-linux-x86_64.tar.gz";

function asset(name, data) {
  const hash = createHash("sha256").update(data).digest("hex");
  return { name, state: "uploaded", size: Buffer.byteLength(data), digest: `sha256:${hash}` };
}

const files = [asset(archive, "archive"), asset("install.sh", "installer")];
const checksums = files.map(file => `${file.digest.slice(7)}  ${file.name}\n`).join("");
const release = {
  tag_name: tag,
  draft: false,
  prerelease: false,
  assets: [...files, asset("SHA256SUMS", checksums)],
};

async function fixture(t) {
  const routes = { [ref]: { object: { type: "commit", sha: commit } }, [byTag]: release };
  const server = createServer((req, res) => {
    const api = req.url.startsWith("/repos/org/repo/");
    const route = api ? req.url.slice("/repos/org/repo/".length) : req.url;
    assert.equal(req.method, "GET");
    assert.equal(req.headers.authorization, api ? "Bearer fixture" : undefined);
    assert.ok(Object.hasOwn(routes, route), `unexpected request: ${route}`);
    const reply = routes[route];
    if (typeof reply === "number") {
      res.writeHead(reply).end();
    } else {
      res.end(api ? JSON.stringify(reply) : reply);
    }
  });
  await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
  t.after(() => new Promise(resolve => server.close(resolve)));
  const origin = `http://127.0.0.1:${server.address().port}`;
  const env = {
    GITHUB_API_URL: origin, GITHUB_SERVER_URL: origin, GITHUB_REPOSITORY: "org/repo",
    GITHUB_SHA: commit, GH_TOKEN: "fixture",
  };
  async function check(expected, ...args) {
    const result = exec(process.execPath, [script, version, ...args], { env, timeout: 5000 });
    if (expected instanceof RegExp) {
      await assert.rejects(result, error => {
        assert.equal(error.code, 1);
        assert.equal(error.stdout, "");
        assert.match(error.stderr, expected);
        return true;
      });
    } else {
      const { stdout, stderr } = await result;
      assert.equal(stdout, expected);
      assert.equal(stderr, "");
    }
  }
  return { routes, check };
}

test("only HTTP 404 permits planning an absent tag or release", async t => {
  const { routes, check } = await fixture(t);
  for (const status of [403, 503]) {
    routes[ref] = status;
    await check(new RegExp(String(status)));
  }
  routes[ref] = 404;
  await check(/no matching tag/);
  routes[byTag] = 404;
  await check("untagged\n");
  routes[ref] = { object: { type: "commit", sha: commit } };
  await check("tagged\n");
  routes[byTag] = 503;
  await check(/503/);
  routes[ref].object.sha = "b".repeat(40);
  routes[byTag] = release;
  await check(/does not name/);
});

test("a draft on a later page stays private until the approved writer checks it", async t => {
  const { routes, check } = await fixture(t);
  routes[byTag] = 404;
  routes["releases?per_page=100&page=1"] = Array.from({ length: 100 }, (_, i) => ({ tag_name: `v0.0.${i}` }));
  routes["releases?per_page=100&page=2"] = [{ ...release, draft: true }];
  await check("tagged\n");
  await check("draft\n", "--include-drafts");
  routes["releases?per_page=100&page=2"] = [];
  await check("tagged\n", "--include-drafts");
  routes["releases?per_page=100&page=1"] = [{}];
  await check(/draft release|release list/i, "--include-drafts");
});

test("a public stable release needs the right commit and every uploaded asset", async t => {
  const { routes, check } = await fixture(t);
  routes[ref] = { object: { type: "tag", sha: "annotation" } };
  routes["git/tags/annotation"] = { object: { type: "commit", sha: commit } };
  routes[publicSums] = checksums;
  await check("published\n", "--verify-assets");
  routes[byTag] = { ...release, prerelease: true };
  await check(/prerelease/);
  for (const bad of [[], [{ ...release.assets[2], size: 0 }], [{ ...release.assets[2], state: "starter" }]]) {
    routes[byTag] = { ...release, assets: [...files, ...bad] };
    await check("incomplete\n");
    await check(/public release/, "--verify-assets");
  }
  routes[byTag] = { ...release, assets: [...release.assets, { state: "uploaded", size: 7 }] };
  await check(/asset/i);
});

test("installer-readable public checksums must match the asset bytes and digests", async t => {
  const { routes, check } = await fixture(t);
  routes[publicSums] = checksums.replace(archive, "x".repeat(archive.length));
  await check(/differs/);
  routes[publicSums] = checksums;
  routes[byTag] = { ...release, assets: [asset(archive, "changed"), ...release.assets.slice(1)] };
  await check(/does not match/);
  for (const bad of ["x", checksums.replaceAll("  ", " *"), checksums.replaceAll("\n", "\r\n"),
                     checksums.replaceAll("\n", "\v"), checksums + checksums]) {
    routes[publicSums] = bad;
    routes[byTag] = { ...release, assets: [...files, asset("SHA256SUMS", bad)] };
    await check(/invalid SHA256SUMS/);
  }
  routes[publicSums] = "a".repeat(4097);
  await check(/oversized/);
});

test("a retry uploads only missing assets and rejects changed or partial uploads", async t => {
  const { routes, check } = await fixture(t);
  const dir = await mkdtemp(join(tmpdir(), "release-state-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const args = ["--include-drafts", "--missing-from", dir];
  routes[byTag] = { ...release, draft: true, assets: [files[0]] };
  await writeFile(join(dir, archive), "archive");
  await check("install.sh\nSHA256SUMS\n", ...args);
  await writeFile(join(dir, archive), "changed");
  await check(/differs/, ...args);
  routes[byTag].assets = [{ ...files[0], state: "starter" }];
  await check(/incomplete upload/, ...args);
});
