import { describe, expect, it } from "vitest";
import { findSamePairing, lanAddress, uniqueLanName } from "./lanBackend";

const lan = (fp: string, hosts: string[], port = 47321) => ({
  kind: "lan" as const,
  configJson: JSON.stringify({ hosts, port, fp }),
});

describe("uniqueLanName", () => {
  it("不重名原样用", () => {
    expect(uniqueLanName("Ye", ["192.168.1.8"], ["WebDAV"])).toBe("Ye");
  });
  it("重名带上地址", () => {
    expect(uniqueLanName("Ye", ["192.168.1.8"], ["Ye"])).toBe("Ye（192.168.1.8）");
  });
  it("带地址还重名再加序号", () => {
    expect(uniqueLanName("Ye", ["192.168.1.8"], ["Ye", "Ye（192.168.1.8）"])).toBe("Ye（192.168.1.8） 2");
  });
  it("没有地址时直接加序号", () => {
    expect(uniqueLanName("Ye", [], ["Ye"])).toBe("Ye 2");
  });
});

describe("findSamePairing", () => {
  const list = [{ kind: "webdav" as const, configJson: "{}" }, lan("AA:BB", ["10.0.0.2"])];
  it("指纹相同（不分大小写）认作同一台", () => {
    expect(findSamePairing(list, "aa:bb")).toBe(list[1]);
  });
  it("指纹不同 / 空指纹不算", () => {
    expect(findSamePairing(list, "CC:DD")).toBeUndefined();
    expect(findSamePairing(list, "")).toBeUndefined();
  });
});

describe("lanAddress", () => {
  it("取第一个地址并补端口", () => {
    expect(lanAddress(lan("x", ["192.168.1.8", "10.0.0.1"]))).toBe("192.168.1.8:47321");
  });
  it("地址自带端口不再补", () => {
    expect(lanAddress(lan("x", ["192.168.1.8:5000"]))).toBe("192.168.1.8:5000");
  });
  it("非局域网源 / 坏配置返回 null", () => {
    expect(lanAddress({ kind: "webdav", configJson: "{}" })).toBeNull();
    expect(lanAddress({ kind: "lan", configJson: "oops" })).toBeNull();
  });
});
