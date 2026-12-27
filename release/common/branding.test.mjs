import assert from "node:assert/strict";
import test from "node:test";

import { releaseAssets, releasePlatforms } from "./collect-assets.mjs";
import { releaseNotes } from "./publish.mjs";
import { serverAsset, serverSystems } from "./servers.mjs";

test("Plyra download links match the files staged for every platform", () => {
  for (const version of ["1.2.3", "1.2.3-beta.1"]) {
    const notes = releaseNotes(version);
    for (const platform of releasePlatforms) {
      for (const asset of releaseAssets(platform, version)) {
        if (asset.feed) continue;
        const stem = asset.directory === "arch" ? "plyra" : "Plyra";
        assert.ok(asset.name.startsWith(`${stem}-${version}-`), asset.name);
        assert.ok(notes.includes(`/${asset.name})`), asset.name);
      }
    }
    for (const system of serverSystems) {
      assert.equal(serverAsset(version, system), `plyra-server-${version}-${system}`);
    }
  }
});
