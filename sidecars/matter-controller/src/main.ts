/**
 * Matter controller sidecar: stdio JSON-RPC over matter.js 0.18.x.
 * Storage calls go back to the Rust parent (never write fabric keys to disk).
 */
import "@matter/nodejs";
import * as readline from "node:readline";
import {
  Crypto,
  Entropy,
  Environment,
  Logger,
  LogLevel,
  MemoryStorageDriver,
  MockCrypto,
  MockStorageService,
  Network,
  NetworkSimulator,
  Seconds,
  StorageService,
  causedBy,
} from "@matter/general";
import { ControllerBehavior, Endpoint, ServerNode } from "@matter/node";
import { OnOffClient } from "@matter/node/behaviors/on-off";
import { OnOffLightDevice } from "@matter/node/devices/on-off-light";
import { FabricAuthority, PasscodeMismatchError } from "@matter/protocol";
import { FabricId, ManualPairingCodeCodec } from "@matter/types";

Logger.level = LogLevel.ERROR;

type Json = null | boolean | number | string | Json[] | { [k: string]: Json };

type RpcReq = {
  jsonrpc: "2.0";
  id?: number | string | null;
  method: string;
  params?: Record<string, Json>;
};

type RpcRes = {
  jsonrpc: "2.0";
  id: number | string | null;
  result?: Json;
  error?: { code: number; message: string; data?: { code: string } };
};

const pending = new Map<
  number | string,
  { resolve: (v: Json) => void; reject: (e: Error) => void }
>();
let nextId = 1;
let controller: ServerNode | undefined;
let virtualDevice: ServerNode | undefined;
let fabricLabel = "NyxAgent";
let simulator: NetworkSimulator | undefined;
let nextHost = 1;

function virtualEnv(id: string): Environment {
  if (!simulator) simulator = new NetworkSimulator();
  const env = new Environment(id);
  const index = nextHost++;
  const crypto = MockCrypto(index);
  env.set(Entropy, crypto);
  env.set(Crypto, crypto);
  env.set(Network, simulator.addHost(index));
  new MockStorageService(env, () => new MemoryStorageDriver({}));
  return env;
}

function write(msg: RpcRes | RpcReq) {
  process.stdout.write(JSON.stringify(msg) + "\n");
}

function reply(id: number | string | null | undefined, result: Json) {
  if (id === undefined || id === null) return;
  write({ jsonrpc: "2.0", id, result });
}

function fail(
  id: number | string | null | undefined,
  code: string,
  message: string,
) {
  if (id === undefined || id === null) return;
  write({
    jsonrpc: "2.0",
    id,
    error: { code: -32000, message, data: { code } },
  });
}

function callParent(method: string, params: Record<string, Json>): Promise<Json> {
  const id = nextId++;
  return new Promise((resolve, reject) => {
    pending.set(id, { resolve, reject });
    write({ jsonrpc: "2.0", id, method, params });
  });
}

/** Storage driver that proxies every get/set to the Rust parent over JSON-RPC. */
class ParentStorageDriver extends MemoryStorageDriver {
  override async get(contexts: string[], key: string): Promise<Uint8Array | undefined> {
    const path = [...contexts, key].join("/");
    const value = await callParent("storage.get", { key: path });
    if (value === null || value === undefined) return undefined;
    if (typeof value !== "string") return undefined;
    return Buffer.from(value, "base64");
  }

  override async set(contexts: string[], key: string, value: Uint8Array): Promise<void> {
    const path = [...contexts, key].join("/");
    await callParent("storage.set", {
      key: path,
      value: Buffer.from(value).toString("base64"),
    });
  }

  override async delete(contexts: string[], key: string): Promise<void> {
    const path = [...contexts, key].join("/");
    await callParent("storage.delete", { key: path });
  }
}

async function ensureController(): Promise<ServerNode> {
  if (controller) return controller;

  const virtual = process.env.MATTER_VIRTUAL === "1";
  if (virtual) {
    await startVirtualDevice();
  }

  const env = virtual
    ? virtualEnv("matter-controller")
    : new Environment("matter-controller", Environment.default);
  if (!virtual) {
    const storage = env.get(StorageService);
    if (process.env.MATTER_PARENT_STORAGE === "1") {
      storage.factory = () => new ParentStorageDriver();
    } else {
      storage.factory = () => new MemoryStorageDriver();
    }
  }

  const node = await ServerNode.create(
    ServerNode.RootEndpointWithoutGroupcast.with(ControllerBehavior),
    {
      environment: env,
      id: "nyx-matter-controller",
      commissioning: { enabled: false },
      controller: {
        adminFabricLabel: fabricLabel,
        ...(virtual ? { adminFabricId: FabricId(1) } : {}),
      },
      network: { autoStartCommissionedPeers: false },
    },
  );
  const fabricAuthority = await node.env.load(FabricAuthority);
  await fabricAuthority.defaultFabric({ adminFabricLabel: fabricLabel });
  if (virtual) {
    env.get(Crypto).entropic = true;
    if (virtualDevice) {
      virtualDevice.env.get(Crypto).entropic = true;
    }
  }
  await node.start();
  controller = node;
  return node;
}

async function startVirtualDevice() {
  if (virtualDevice) return;
  const decoded = ManualPairingCodeCodec.decode("34970112332");
  const deviceEnv = virtualEnv("virtual-device");
  const device = await ServerNode.create({
    id: "virtual-onoff",
    environment: deviceEnv,
    productDescription: { name: "Virtual OnOff", deviceType: 256 },
    commissioning: {
      passcode: decoded.passcode,
      discriminator: 3840,
    },
  });
  await device.add(
    new Endpoint(OnOffLightDevice, { id: "light", onOff: { onOff: false } }),
  );
  await device.start();
  virtualDevice = device;
}

function nodeIdOf(peer: ServerNode): string {
  const id = peer.state.commissioning?.peerAddress?.nodeId;
  return id === undefined || id === null ? String(peer.id) : String(id);
}

async function findPeer(node: ServerNode, nodeId: string): Promise<ServerNode> {
  const fabricAuthority = await node.env.load(FabricAuthority);
  const fabric = await fabricAuthority.defaultFabric({ adminFabricLabel: fabricLabel });
  for (const peer of node.peers.commissioned) {
    if (nodeIdOf(peer) === nodeId) return peer;
  }
  // Also try fabric address lookup when the id is numeric.
  const asNum = Number(nodeId);
  if (Number.isFinite(asNum)) {
    const peer = node.peers.get(fabric.addressOf(asNum as never));
    if (peer) return peer;
  }
  throw Object.assign(new Error(`node ${nodeId} is not commissioned`), {
    code: "node_missing",
  });
}

async function handleCommission(params: Record<string, Json> | undefined) {
  const code = String(params?.code ?? "").replace(/[^0-9]/g, "");
  if (code.length < 11) {
    throw Object.assign(new Error("pairing code is too short"), {
      code: "pase_failed",
    });
  }
  let decoded;
  try {
    decoded = ManualPairingCodeCodec.decode(code);
  } catch {
    throw Object.assign(new Error("pairing code is invalid"), {
      code: "pase_failed",
    });
  }
  const node = await ensureController();
  // Virtual device is created with long discriminator 3840 (short 15), matching
  // the standard test code 34970112332. Prefer the long discriminator so mDNS
  // discovery does not miss the in-process advertiser.
  const commissionOpts: Record<string, unknown> = {
    passcode: decoded.passcode,
    discoveryCapabilities: { onIpNetwork: true },
    autoSubscribe: false,
    timeout: Seconds(30),
    onAttestationFailure: (findings: { level: string }[]) =>
      findings.every((f) => f.level !== "error"),
  };
  if (process.env.MATTER_VIRTUAL === "1" && decoded.shortDiscriminator === 15) {
    commissionOpts.discriminator = 3840;
  } else {
    commissionOpts.shortDiscriminator = decoded.shortDiscriminator;
  }
  try {
    const peer = await node.peers.commission(commissionOpts as never);
    if (!peer.lifecycle.isSeeded) {
      await Promise.race([
        new Promise<void>((r) => peer.lifecycle.seeded.on(() => r())),
        new Promise<void>((_, rej) =>
          setTimeout(() => rej(new Error("seed timeout")), 20_000),
        ),
      ]);
    }
    return { nodeId: nodeIdOf(peer) };
  } catch (e) {
    if (causedBy(e, PasscodeMismatchError)) {
      throw Object.assign(new Error("PASE failed"), { code: "pase_failed" });
    }
    const msg = e instanceof Error ? e.message : String(e);
    if (
      /table full|fabric table|max fabrics|no space for fabric|addnoc.*full|full.*addnoc/i.test(
        msg,
      )
    ) {
      throw Object.assign(new Error(msg), { code: "fabric_slots_full" });
    }
    if (/passcode|pase|discriminator|not found|timeout|discovery/i.test(msg)) {
      throw Object.assign(new Error(msg), { code: "pase_failed" });
    }
    throw e;
  }
}

async function handleRead(params: Record<string, Json> | undefined) {
  const nodeId = String(params?.node ?? "");
  const endpoint = Number(params?.endpoint ?? 1);
  const cluster = String(params?.cluster ?? "");
  const attr = String(params?.attr ?? "");
  const node = await ensureController();
  const peer = await findPeer(node, nodeId);
  if (!peer.lifecycle.isSeeded) {
    await Promise.race([
      new Promise<void>((r) => peer.lifecycle.seeded.on(() => r())),
      new Promise<void>((_, rej) =>
        setTimeout(() => rej(new Error("seed timeout")), 10_000),
      ),
    ]);
  }
  const ep = peer.endpoints.for(endpoint);
  if (!ep) throw new Error(`endpoint ${endpoint} missing`);
  if (cluster === "OnOff" && attr === "onOff") {
    return ep.stateOf(OnOffClient).onOff;
  }
  const behavior = ep.behaviors.types.find(
    (b) => b.name?.toLowerCase() === cluster.toLowerCase() || b.id === cluster,
  );
  if (!behavior) throw new Error(`cluster ${cluster} missing`);
  const state = ep.stateOf(behavior.id) as Record<string, Json>;
  return state[attr] ?? null;
}

async function handleInvoke(params: Record<string, Json> | undefined) {
  const nodeId = String(params?.node ?? "");
  const endpoint = Number(params?.endpoint ?? 1);
  const cluster = String(params?.cluster ?? "");
  const command = String(params?.command ?? "");
  const args = (params?.args as Record<string, Json>) ?? {};
  const node = await ensureController();
  const peer = await findPeer(node, nodeId);
  const ep = peer.endpoints.for(endpoint);
  if (!ep) throw new Error(`endpoint ${endpoint} missing`);
  if (cluster === "OnOff") {
    const client = OnOffClient;
    if (command === "On" || command === "on") {
      await ep.act((a) => a.get(client).on());
      return true;
    }
    if (command === "Off" || command === "off") {
      await ep.act((a) => a.get(client).off());
      return true;
    }
    if (command === "Toggle" || command === "toggle") {
      await ep.act((a) => a.get(client).toggle());
      return true;
    }
  }
  const commands = ep.commandsOf(
    ep.behaviors.types.find(
      (b) => b.name?.toLowerCase() === cluster.toLowerCase() || b.id === cluster,
    )?.id ?? cluster,
  ) as Record<string, (req?: Record<string, Json>) => Promise<Json>>;
  const fn = commands[command];
  if (typeof fn !== "function") throw new Error(`command ${command} missing`);
  return (await fn(args)) ?? true;
}

async function handleRemove(params: Record<string, Json> | undefined) {
  const nodeId = String(params?.node ?? "");
  const node = await ensureController();
  const peer = await findPeer(node, nodeId);
  try {
    if (peer.lifecycle.isConnected) {
      await peer.decommission();
    } else {
      await peer.delete();
    }
  } catch {
    await peer.delete();
  }
  return true;
}

async function dispatch(req: RpcReq) {
  try {
    switch (req.method) {
      case "commission":
        reply(req.id, await handleCommission(req.params));
        return;
      case "read":
        reply(req.id, await handleRead(req.params));
        return;
      case "invoke":
        reply(req.id, await handleInvoke(req.params));
        return;
      case "remove":
        reply(req.id, await handleRemove(req.params));
        return;
      case "ping":
        reply(req.id, { ok: true });
        return;
      default:
        fail(req.id, "unknown_method", `unknown method ${req.method}`);
    }
  } catch (e) {
    const code =
      e && typeof e === "object" && "code" in e && typeof (e as { code: unknown }).code === "string"
        ? (e as { code: string }).code
        : "error";
    const message = e instanceof Error ? e.message : String(e);
    fail(req.id, code, message);
  }
}

async function onLine(line: string) {
  const trimmed = line.trim();
  if (!trimmed) return;
  let msg: RpcReq | RpcRes;
  try {
    msg = JSON.parse(trimmed) as RpcReq | RpcRes;
  } catch {
    return;
  }
  if ("method" in msg && typeof msg.method === "string") {
    await dispatch(msg as RpcReq);
    return;
  }
  if ("id" in msg && msg.id !== undefined && msg.id !== null && pending.has(msg.id)) {
    const waiter = pending.get(msg.id)!;
    pending.delete(msg.id);
    if ("error" in msg && msg.error) {
      waiter.reject(new Error(msg.error.message));
    } else {
      waiter.resolve((msg as RpcRes).result ?? null);
    }
  }
}

async function shutdown() {
  try {
    await controller?.close();
  } catch {
    /* ignore */
  }
  try {
    await virtualDevice?.close();
  } catch {
    /* ignore */
  }
  process.exit(0);
}

const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on("line", (line) => {
  void onLine(line);
});
rl.on("close", () => {
  void shutdown();
});
process.on("SIGTERM", () => {
  void shutdown();
});
process.on("SIGINT", () => {
  void shutdown();
});

// Ready signal so the parent can wait without racing the first request.
write({ jsonrpc: "2.0", method: "ready", params: { version: "0.18.1" } } as RpcReq);
