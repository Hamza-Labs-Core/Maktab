// Test-only trap injector. Playwright appends this module's body to a worker entry
// module on the wire, so release binaries carry no test hook.
//
// When the test posts to the named channel it runs a real WebAssembly `unreachable`,
// which the shell must observe as a worker `error` event with no usable message.
{
  const trap = new WebAssembly.Instance(new WebAssembly.Module(new Uint8Array([
    0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, // magic, version
    0x01, 0x04, 0x01, 0x60, 0x00, 0x00, // type: () -> ()
    0x03, 0x02, 0x01, 0x00, // one function of that type
    0x07, 0x05, 0x01, 0x01, 0x74, 0x00, 0x00, // export "t"
    0x0a, 0x05, 0x01, 0x03, 0x00, 0x00, 0x0b, // body: unreachable
  ]))).exports.t;
  const channel = new BroadcastChannel("__TRAP_CHANNEL__");
  // Sent "applied", it traps once the next edit is in. Nothing it is asked after that is
  // answered, so the shell knows of the edit and not where it put the caret.
  let armed = false, dead = false;
  const post = self.postMessage.bind(self);
  self.postMessage = (message, ...rest) => {
    if (dead) return;
    // Behind version, session, generation, request, revision and view: the kind of the answer.
    const applied = armed && message?.header instanceof ArrayBuffer && new Uint8Array(message.header)[34] === 5;
    post(message, ...rest);
    if (applied) {
      dead = true;
      setTimeout(trap);
    }
  };
  channel.addEventListener("message", ({ data }) => {
    if (data === "applied") armed = true;
    else trap();
  });
  self.__maktabTrapChannel = channel;
}
