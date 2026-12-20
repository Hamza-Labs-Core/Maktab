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
  channel.addEventListener("message", () => trap());
  self.__maktabTrapChannel = channel;
}
