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
import { BridgedDeviceBasicInformationServer } from "@matter/node/behaviors/bridged-device-basic-information";
import { DoorLockServer } from "@matter/node/behaviors/door-lock";
import { LevelControlServer } from "@matter/node/behaviors/level-control";
import { OnOffClient, OnOffServer } from "@matter/node/behaviors/on-off";
import { WindowCoveringServer } from "@matter/node/behaviors/window-covering";
import { DimmableLightDevice } from "@matter/node/devices/dimmable-light";
import { DoorLockDevice } from "@matter/node/devices/door-lock";
import { OnOffLightDevice } from "@matter/node/devices/on-off-light";
import { OnOffPlugInUnitDevice } from "@matter/node/devices/on-off-plug-in-unit";
import { WindowCoveringDevice } from "@matter/node/devices/window-covering";
import { AggregatorEndpoint } from "@matter/node/endpoints/aggregator";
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
let bridgeNode: ServerNode | undefined;
let bridgeEndpoints: { deviceId: string; endpointId: string; number?: number }[] = [];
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

type BridgeDeviceSpec = {
  id: string;
  name: string;
  kind: string;
};

function emitBridgeCommand(
  deviceId: string,
  cluster: string,
  command: string,
  args: Record<string, Json> = {},
) {
  write({
    jsonrpc: "2.0",
    method: "bridge.command",
    params: { deviceId, cluster, command, args },
  });
}

function makeBridgedEndpoint(spec: BridgeDeviceSpec, index: number): Endpoint {
  const safeId = `ep-${index}-${spec.id.replace(/[^a-zA-Z0-9_-]/g, "_")}`.slice(0, 32);
  const kind = spec.kind.toLowerCase();
  const deviceId = spec.id;

  class BridgedOnOff extends OnOffServer {
    override async on() {
      await super.on();
      emitBridgeCommand(deviceId, "OnOff", "On");
    }
    override async off() {
      await super.off();
      emitBridgeCommand(deviceId, "OnOff", "Off");
    }
    override async toggle() {
      await super.toggle();
      emitBridgeCommand(deviceId, "OnOff", "Toggle");
    }
  }

  class BridgedLevel extends LevelControlServer {
    override async moveToLevel(req: Parameters<LevelControlServer["moveToLevel"]>[0]) {
      await super.moveToLevel(req);
      emitBridgeCommand(deviceId, "LevelControl", "MoveToLevel", {
        level: req.level,
      });
    }
    override async moveToLevelWithOnOff(
      req: Parameters<LevelControlServer["moveToLevelWithOnOff"]>[0],
    ) {
      await super.moveToLevelWithOnOff(req);
      emitBridgeCommand(deviceId, "LevelControl", "MoveToLevelWithOnOff", {
        level: req.level,
      });
    }
  }

  class BridgedCovering extends WindowCoveringServer.with("Lift", "PositionAwareLift") {
    override async upOrOpen() {
      await super.upOrOpen();
      emitBridgeCommand(deviceId, "WindowCovering", "UpOrOpen");
    }
    override async downOrClose() {
      await super.downOrClose();
      emitBridgeCommand(deviceId, "WindowCovering", "DownOrClose");
    }
    override async goToLiftPercentage(
      req: Parameters<WindowCoveringServer["goToLiftPercentage"]>[0],
    ) {
      await super.goToLiftPercentage(req);
      emitBridgeCommand(deviceId, "WindowCovering", "GoToLiftPercentage", {
        liftPercent100thsValue: req.liftPercent100thsValue,
      });
    }
  }

  class BridgedLock extends DoorLockServer {
    override async lockDoor(req: Parameters<DoorLockServer["lockDoor"]>[0]) {
      await super.lockDoor(req);
      emitBridgeCommand(deviceId, "DoorLock", "LockDoor");
    }
    override async unlockDoor(req: Parameters<DoorLockServer["unlockDoor"]>[0]) {
      await super.unlockDoor(req);
      emitBridgeCommand(deviceId, "DoorLock", "UnlockDoor");
    }
  }

  const basicInfo = {
    nodeLabel: spec.name.slice(0, 32) || spec.id.slice(0, 32),
    reachable: true,
  };

  if (kind === "plug" || kind === "switch") {
    return new Endpoint(
      OnOffPlugInUnitDevice.with(BridgedOnOff, BridgedDeviceBasicInformationServer),
      {
        id: safeId,
        bridgedDeviceBasicInformation: basicInfo,
        onOff: { onOff: false },
      },
    );
  }
  if (kind.startsWith("cover")) {
    return new Endpoint(
      WindowCoveringDevice.with(BridgedCovering, BridgedDeviceBasicInformationServer),
      {
        id: safeId,
        bridgedDeviceBasicInformation: basicInfo,
      },
    );
  }
  if (kind === "lock") {
    return new Endpoint(
      DoorLockDevice.with(BridgedLock, BridgedDeviceBasicInformationServer),
      {
        id: safeId,
        bridgedDeviceBasicInformation: basicInfo,
      },
    );
  }
  if (kind === "dimmable_light") {
    return new Endpoint(
      DimmableLightDevice.with(BridgedOnOff, BridgedLevel, BridgedDeviceBasicInformationServer),
      {
        id: safeId,
        bridgedDeviceBasicInformation: basicInfo,
        onOff: { onOff: false },
      },
    );
  }
  return new Endpoint(
    OnOffLightDevice.with(BridgedOnOff, BridgedDeviceBasicInformationServer),
    {
      id: safeId,
      bridgedDeviceBasicInformation: basicInfo,
      onOff: { onOff: false },
    },
  );
}

function bridgeStatusPayload() {
  if (!bridgeNode) {
    return {
      running: false,
      qrPairingCode: "",
      manualPairingCode: "",
      endpoints: 0,
    };
  }
  const codes = bridgeNode.state.commissioning.pairingCodes;
  return {
    running: true,
    qrPairingCode: codes.qrPairingCode,
    manualPairingCode: codes.manualPairingCode,
    endpoints: bridgeEndpoints.length,
  };
}

async function handleBridgeStart(params: Record<string, Json> | undefined) {
  await handleBridgeStop();

  const virtual = process.env.MATTER_VIRTUAL === "1";
  const env = virtual
    ? virtualEnv("matter-bridge")
    : new Environment("matter-bridge", Environment.default);
  if (!virtual) {
    const storage = env.get(StorageService);
    if (process.env.MATTER_PARENT_STORAGE === "1") {
      storage.factory = () => new ParentStorageDriver();
    } else {
      storage.factory = () => new MemoryStorageDriver();
    }
  }

  const passcode =
    typeof params?.passcode === "number" ? params.passcode : 20202021;
  // In virtual mode the controller's own test light already answers on 3840,
  // so a bridge on 3840 would lose the commission to it.
  const discriminator =
    typeof params?.discriminator === "number" ? params.discriminator : virtual ? 3841 : 3840;

  const node = await ServerNode.create({
    id: "nyx-matter-bridge",
    environment: env,
    productDescription: {
      name: "Nyx Agent Bridge",
      deviceType: 0x000e,
    },
    basicInformation: {
      vendorName: "Nyx Agent",
      vendorId: 0xfff1,
      productName: "Nyx Agent Bridge",
      productId: 0x8001,
      nodeLabel: "Nyx Agent Bridge",
    },
    commissioning: {
      passcode,
      discriminator,
    },
  });

  const aggregator = new Endpoint(AggregatorEndpoint, { id: "aggregator" });
  await node.add(aggregator);

  const rawDevices = Array.isArray(params?.devices) ? params.devices : [];
  const mapped: { deviceId: string; endpointId: string; number?: number }[] = [];
  for (let i = 0; i < rawDevices.length; i++) {
    const item = rawDevices[i] as Record<string, Json>;
    const spec: BridgeDeviceSpec = {
      id: String(item?.id ?? `device-${i}`),
      name: String(item?.name ?? item?.id ?? `Device ${i + 1}`),
      kind: String(item?.kind ?? "light"),
    };
    const ep = makeBridgedEndpoint(spec, i);
    await aggregator.add(ep);
    mapped.push({
      deviceId: spec.id,
      endpointId: ep.id,
      number: ep.number,
    });
  }

  if (virtual) {
    env.get(Crypto).entropic = true;
  }
  await node.start();
  bridgeNode = node;
  bridgeEndpoints = mapped;
  return bridgeStatusPayload();
}

async function handleBridgeStop() {
  if (bridgeNode) {
    try {
      await bridgeNode.close();
    } catch {
      /* ignore */
    }
    bridgeNode = undefined;
    bridgeEndpoints = [];
  }
  return bridgeStatusPayload();
}

async function handleBridgeVirtualWrite(params: Record<string, Json> | undefined) {
  if (process.env.MATTER_VIRTUAL !== "1") {
    throw new Error("bridge.virtualWrite requires MATTER_VIRTUAL=1");
  }
  if (!bridgeNode) {
    throw new Error("bridge is not running");
  }
  const deviceId = String(params?.deviceId ?? "");
  const command = String(params?.command ?? "On");
  const entry = bridgeEndpoints.find((e) => e.deviceId === deviceId);
  if (!entry) {
    throw new Error(`bridged device ${deviceId} not found`);
  }

  const ctrl = await ensureController();
  const manual = bridgeNode.state.commissioning.pairingCodes.manualPairingCode;
  const decoded = ManualPairingCodeCodec.decode(manual);
  const peer = await ctrl.peers.commission({
    passcode: decoded.passcode,
    discriminator: bridgeNode.state.commissioning.discriminator,
    discoveryCapabilities: { onIpNetwork: true },
    autoSubscribe: false,
    timeout: Seconds(30),
    onAttestationFailure: (findings: { level: string }[]) =>
      findings.every((f) => f.level !== "error"),
  } as never);
  if (!peer.lifecycle.isSeeded) {
    await Promise.race([
      new Promise<void>((r) => peer.lifecycle.seeded.on(() => r())),
      new Promise<void>((_, rej) =>
        setTimeout(() => rej(new Error("seed timeout")), 20_000),
      ),
    ]);
  }
  const epNum = entry.number;
  const ep = epNum !== undefined ? peer.endpoints.for(epNum) : undefined;
  if (!ep) {
    throw new Error(`commissioned bridge endpoint ${String(epNum)} missing`);
  }
  if (command === "Off" || command === "off") {
    await ep.act((a) => a.get(OnOffClient).off());
  } else {
    await ep.act((a) => a.get(OnOffClient).on());
  }
  return { ok: true, nodeId: nodeIdOf(peer), endpoint: epNum ?? null };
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
      case "bridge.start":
        reply(req.id, await handleBridgeStart(req.params));
        return;
      case "bridge.stop":
        reply(req.id, await handleBridgeStop());
        return;
      case "bridge.status":
        reply(req.id, bridgeStatusPayload());
        return;
      case "bridge.virtualWrite":
        reply(req.id, await handleBridgeVirtualWrite(req.params));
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

let requestQueue: Promise<void> = Promise.resolve();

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
    const req = msg as RpcReq;
    requestQueue = requestQueue.then(() => dispatch(req)).catch(() => {});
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
    await bridgeNode?.close();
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
  void requestQueue.then(() => shutdown());
});
process.on("SIGTERM", () => {
  void shutdown();
});
process.on("SIGINT", () => {
  void shutdown();
});

// Ready signal so the parent can wait without racing the first request.
write({ jsonrpc: "2.0", method: "ready", params: { version: "0.18.1" } } as RpcReq);
