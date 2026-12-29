import test from "node:test";
import assert from "node:assert/strict";
import { unpack } from "../../crates/maktab-web/js/recovery.mjs";
const bundle = (h, tail) => new TextEncoder().encode(JSON.stringify(h) + "\n" + tail);
for (const [format, app] of Object.entries({ docx:"nosos", xlsx:"jadawel", pptx:"shara2e7", drawio:"rosoom", pdf:"wathaeq" })) {
  test("recover " + app + " with a partial last operation", () => {
    const data = unpack(bundle({version:2, format, originalBytes:2, acknowledged:1, pending:1},
      "AB\x01\0\0\0x\x02\0\0\0y"));
    assert.equal(data.app, app);
    assert.equal(new TextDecoder().decode(data.original), "AB");
    assert.equal(data.count, 2);
    assert.equal(data.operations.length, 10);
  });
}
test("plain draft and invalid lengths", () => {
  assert.equal(new TextDecoder().decode(unpack(bundle({version:1,format:"plain_text", originalBytes:1,draftBytes:2}, "xAB")).draft),"AB");
  for (const originalBytes of [-1,1.5,100000000]) assert.throws(() => unpack(bundle({version:2,format:"pdf",originalBytes}, "A")));
  assert.throws(() => unpack(bundle({version:2, format:"constructor",originalBytes:1}, "x")));
});
