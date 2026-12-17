import { createInterface } from "node:readline";
const address = new URL(process.argv[1]);
if (address.protocol !== "ws:" || address.hostname !== "127.0.0.1" ||
    !address.port || address.pathname !== "/" || address.search ||
    address.hash || address.username || address.password) {
  throw Error("Invalid local shared host address");
}
const socket = new WebSocket(address);
const input = createInterface({ input: process.stdin, crlfDelay: Infinity });
socket.addEventListener("open", () => {
  process.stdout.write('{"transport_ready":true}\n');
  input.on("line", line => socket.send(line));
});
socket.addEventListener("message", ({ data }) => {
  if (typeof data !== "string") return process.exit(1);
  process.stdout.write(JSON.stringify(JSON.parse(data)) + "\n");
});
socket.addEventListener("close", () => process.exit(1));
socket.addEventListener("error", () => process.exit(1));
input.on("close", () => {
  socket.close();
  process.exit(0);
});
