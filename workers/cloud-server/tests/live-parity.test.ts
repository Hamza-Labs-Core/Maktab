import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { Net } from "./harness.ts";
import { Outbound } from "../../../crates/maktab-web/js/live-wire.mjs";

test("regional parity: identical HELLO bytes and viewer JSON after restart", async t => {
  const fixture = JSON.parse(readFileSync(new URL("../../../crates/maktab-server/tests/live_parity.json", import.meta.url), "utf8"));
  const hello = new Outbound(fixture.doc).frame("hello", {
    codec:"loro_v1", schema:1, peer:31, vector:new Uint8Array([0]), frontier:new Uint8Array([0]),
    last_lsn:0, generation:0, capabilities:0
  });
  assert.equal(Buffer.from(hello).toString("hex"), fixture.hello);

  const net = await Net.create("nosos", [{ref:"p", kind:"paragraph", text:"canary"}]);
  t.after(() => net.close());
  net.grant("bob","editor");
  net.grant("vera","viewer");
  const editor = net.join("bob");
  await net.settle();
  const target = editor.view.list()[0].id;
  editor.edit((m:any) => m.edit(target,""));
  await net.settle(() => editor.status === "saved" && net.store.row.rev === 1);
  net.wake();
  const response = await net.http("vera","/v1/live/"+net.id+"/projection");
  fixture.projection.nodes[0].id = target;
  assert.deepEqual(await response.json(), fixture.projection);
});
