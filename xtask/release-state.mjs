import { createHash } from "node:crypto";
import { createReadStream } from "node:fs";
import { join } from "node:path";
import { parseArgs } from "node:util";

const payloads = ["telmoni-linux-x86_64.tar.gz", "install.sh"];
const requiredAssets = [...payloads, "SHA256SUMS"];
const { GITHUB_API_URL, GITHUB_SERVER_URL, GITHUB_REPOSITORY, GITHUB_SHA, GH_TOKEN } = process.env;

async function github(path) {
  const url = `${GITHUB_API_URL}/repos/${GITHUB_REPOSITORY}/${path}`;
  let response;
  try {
    response = await fetch(url, {
      headers: { Authorization: `Bearer ${GH_TOKEN}` },
      signal: AbortSignal.timeout(30_000),
    });
  } catch {
    throw new Error(`GitHub request failed for ${path}`);
  }
  if (response.status === 404) return null;
  if (!response.ok) throw new Error(`GitHub answered HTTP ${response.status} for ${path}`);
  const document = await response.json().catch(() => {
    throw new Error(`invalid JSON for ${path}`);
  });
  if (document === null) throw new Error(`empty JSON document for ${path}`);
  return document;
}

async function findRelease(tag, includeDrafts) {
  const release = await github(`releases/tags/${tag}`);
  if (release !== null || !includeDrafts) return release;
  // The approved publisher can also see drafts absent from the tag lookup.
  for (let page = 1; ; page++) {
    const releases = await github(`releases?per_page=100&page=${page}`);
    if (!Array.isArray(releases)) throw new Error("cannot inspect draft releases");
    for (const entry of releases) {
      if (typeof entry?.tag_name !== "string" || !entry.tag_name) {
        throw new Error("cannot inspect draft releases: missing tag name");
      }
      if (entry.tag_name === tag) return entry;
    }
    if (releases.length < 100) return null;
  }
}

async function verifyChecksums(tag, assets) {
  // The installer needs an anonymous download, including any redirect to asset storage.
  const url = `${GITHUB_SERVER_URL}/${GITHUB_REPOSITORY}/releases/download/${tag}/SHA256SUMS`;
  const response = await fetch(url, { signal: AbortSignal.timeout(30_000) });
  if (!response.ok || !response.body) {
    throw new Error(`cannot download ${tag} SHA256SUMS (HTTP ${response.status})`);
  }
  const chunks = [];
  let size = 0;
  for await (const chunk of response.body) {
    size += chunk.length;
    if (size > 4096) throw new Error(`${tag} has an oversized SHA256SUMS`);
    chunks.push(chunk);
  }
  const data = Buffer.concat(chunks);
  const manifest = assets.get("SHA256SUMS");
  const digest = createHash("sha256").update(data).digest("hex");
  if (size !== manifest.size || `sha256:${digest}` !== manifest.digest) {
    throw new Error(`${tag} public SHA256SUMS differs from its uploaded asset`);
  }

  // Decode byte-for-byte so a non-ASCII filename cannot alias an installer's entry.
  const lines = data.toString("latin1").split("\n");
  if (lines.at(-1) === "") lines.pop();
  const found = new Map();
  for (const line of lines) {
    const record = /^([0-9a-f]{64})  ([A-Za-z0-9_.-]+)$/.exec(line);
    if (!record || found.has(record[2])) throw new Error(`${tag} has an invalid SHA256SUMS entry`);
    found.set(record[2], `sha256:${record[1]}`);
  }
  const matches = payloads.every((name) => found.has(name) && found.get(name) === assets.get(name).digest);
  if (found.size !== payloads.length || !matches) {
    throw new Error(`${tag} SHA256SUMS does not match the uploaded release assets`);
  }
}

function uploaded(asset) {
  return asset?.state === "uploaded" && Number.isSafeInteger(asset.size) && asset.size > 0;
}

async function missingAssets(directory, assets) {
  const missing = [];
  for (const name of requiredAssets) {
    const asset = assets.get(name);
    if (!asset) {
      missing.push(name);
      continue;
    }
    if (!uploaded(asset)) {
      throw new Error(`existing ${name} is an incomplete upload; remove the failed asset before retrying`);
    }
    // A retry can rebuild the archive; keep existing assets only for an identical build.
    const hash = createHash("sha256");
    let size = 0;
    for await (const chunk of createReadStream(join(directory, name))) {
      hash.update(chunk);
      size += chunk.length;
    }
    if (size !== asset.size || `sha256:${hash.digest("hex")}` !== asset.digest) {
      throw new Error(`existing ${name} differs; rerun the failed job with the original build artifacts`);
    }
  }
  return missing;
}

async function inspect(tag, includeDrafts) {
  if (!GITHUB_API_URL || !GITHUB_REPOSITORY || !GITHUB_SHA || !GH_TOKEN) {
    throw new Error("missing GitHub release environment");
  }

  const ref = await github(`git/ref/tags/${tag}`);
  if (ref !== null) {
    let object = ref.object;
    while (object?.type === "tag") {
      const annotation = await github(`git/tags/${encodeURIComponent(object.sha)}`);
      if (!annotation) throw new Error(`unreadable annotated tag ${tag}`);
      object = annotation.object;
    }
    if (object?.type !== "commit" || object.sha !== GITHUB_SHA) {
      throw new Error(`${tag} does not name the dispatched commit ${GITHUB_SHA}`);
    }
  }

  const release = await findRelease(tag, includeDrafts);
  if (release === null) return { state: ref === null ? "untagged" : "tagged" };
  if (ref === null || release.tag_name !== tag) throw new Error(`release ${tag} has no matching tag`);
  if (release.prerelease) {
    throw new Error(`${tag} is marked as a prerelease; inspect it before publishing a stable version`);
  }
  if (!Array.isArray(release.assets)) throw new Error(`cannot inspect release assets for ${tag}`);
  const assets = new Map();
  for (const asset of release.assets) {
    if (typeof asset?.name !== "string" || !asset.name || assets.has(asset.name)) {
      throw new Error(`cannot identify release assets for ${tag}`);
    }
    assets.set(asset.name, asset);
  }
  if (release.draft === true) return { state: "draft", assets };
  if (release.draft !== false) throw new Error(`unknown draft status for ${tag}`);
  if (!requiredAssets.every((name) => uploaded(assets.get(name)))) return { state: "incomplete", assets };
  await verifyChecksums(tag, assets);
  return { state: "published", assets };
}

async function releaseState() {
  const { values, positionals } = parseArgs({
    allowPositionals: true,
    options: {
      "include-drafts": { type: "boolean" },
      "missing-from": { type: "string" },
      "verify-assets": { type: "boolean" },
      help: { type: "boolean", short: "h" },
    },
  });
  if (values.help) {
    return ["Usage: release-state.mjs VERSION [--include-drafts] [--missing-from DIRECTORY] [--verify-assets]"];
  }
  if (positionals.length !== 1 || !/^\d+\.\d+\.\d+$/.test(positionals[0])) {
    throw new Error("expected a numeric release version");
  }
  const { state, assets } = await inspect(`v${positionals[0]}`, values["include-drafts"]);
  if (values["verify-assets"] && state !== "published") {
    throw new Error("the verified public release is required before publishing the crate");
  }
  if (values["missing-from"] === undefined) return [state];
  if (!assets) throw new Error("release disappeared before uploading assets");
  return missingAssets(values["missing-from"], assets);
}

try {
  for (const line of await releaseState()) console.log(line);
} catch (error) {
  console.error(`Release check failed: ${error.message}`);
  process.exitCode = 1;
}
