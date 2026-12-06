import { existsSync, readFileSync } from "node:fs";
import { homedir } from "node:os";
import { join } from "node:path";

export type ProviderCfg = {
  type: "anthropic" | "openai";
  baseUrl: string;
  apiKey?: string;
};

export type Config = {
  provider: string;
  model: string;
  maxTokens: number;
  providers: Record<string, ProviderCfg>;
  multi: string[];
};

export type ResolvedModel = { name: string; provider: ProviderCfg; model: string };

export const configDir = () => process.env.ZEROCODE_HOME || join(homedir(), ".zerocode");
export const configPath = () => join(configDir(), "config.json");
export const apiKeyEnv = (name: string) =>
  `ZEROCODE_${name.toUpperCase().replace(/[^A-Z0-9]/g, "_")}_API_KEY`;

const DEFAULTS: Config = {
  provider: "anthropic",
  model: "claude-sonnet-5-5",
  maxTokens: 8192,
  providers: {
    anthropic: { type: "anthropic", baseUrl: "https://api.anthropic.com", apiKey: "" },
    openai: { type: "openai", baseUrl: "https://api.openai.com/v1", apiKey: "" },
  },
  multi: [],
};

export function loadConfig(): Config {
  let raw: any = {};
  const p = configPath();
  if (existsSync(p)) raw = JSON.parse(readFileSync(p, "utf8"));

  const providers: Record<string, ProviderCfg> = {};
  for (const [name, v] of Object.entries(DEFAULTS.providers)) providers[name] = { ...v };
  for (const [name, v] of Object.entries(raw.providers ?? {})) {
    providers[name] = { ...(providers[name] ?? {}), ...(v as any) };
  }

  for (const [name, pv] of Object.entries(providers)) {
    let key: string = (pv as any).apiKey || "";
    if (key.startsWith("env:")) key = process.env[key.slice(4)] || "";
    key ||= process.env[apiKeyEnv(name)] || "";
    key ||= process.env[pv.type === "anthropic" ? "ANTHROPIC_API_KEY" : "OPENAI_API_KEY"] || "";
    pv.apiKey = key;
  }

  return {
    provider: raw.provider ?? DEFAULTS.provider,
    model: raw.model ?? DEFAULTS.model,
    maxTokens: Number(raw.maxTokens ?? DEFAULTS.maxTokens),
    providers,
    multi: Array.isArray(raw.multi) ? raw.multi : DEFAULTS.multi,
  };
}

export function resolveModel(ref: string, cfg: Config): ResolvedModel {
  const [name, ...rest] = ref.split(":");
  const provider = cfg.providers[name || cfg.provider];
  if (!provider) {
    throw new Error(`Unknown provider "${name}". Configured: ${Object.keys(cfg.providers).join(", ")}`);
  }
  return { name: name || cfg.provider, provider, model: rest.join(":") || cfg.model };
}
