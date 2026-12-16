/**
 * 模型提供商面板的纯规则。
 *
 * 这里只放**没有 React 状态**的转换与校验：展示标签、草稿形状、id 分配、
 * 保存载荷与候选过滤。服务端设置是唯一数据来源；本文件不保留第二份默认值，
 * 只描述“草稿 → 待保存载荷”的规范化规则，供 hook 与子组件共用。
 *
 * 校验文案与提交顺序必须与核心保持一致：id 形状、id 唯一、至少一个模型、
 * 非 Ollama 必须有 Base URL。
 */

import type {
  ApiKeySource,
  ModelProviderInput,
  ModelProviderKind,
  ModelProviderSettings,
  ModelSettings,
} from "../bridge/types";
import { MODEL_PROVIDER_PRESETS } from "../bridge/types";
import { dynamicLabelMap, getLocale, t, toLowerForLocale } from "../i18n";

/** 提供商种类的展示文案；键必须与 generated `ModelProviderKind` 完全一致。 */
const KIND_LABELS: Record<ModelProviderKind, string> = dynamicLabelMap({
  opencode_go: "provider.kind.opencode_go",
  openai_compatible: "provider.kind.openai_compatible",
  ollama: "provider.kind.ollama",
});

/**
 * 思考强度的缺省档位：`auto` 表示跟随模型默认，请求体不加任何思考参数。
 *
 * 与核心 `ReasoningEffort` 的稳定取值一致；未知历史值在草稿层回落到这里。
 */
export const DEFAULT_REASONING_EFFORT = "auto";

/** 是否向模型发送图片预览的缺省开关；默认开启，发图失败时运行时自动降级纯文本。 */
export const DEFAULT_VISION_ENABLED = true;

/** 思考强度的下拉选项（值 + 本地化文案），顺序与核心的档位顺序一致。 */
export const REASONING_EFFORT_OPTIONS = [
  {
    value: "auto",
    get label() {
      return t("provider.reasoning.auto");
    },
  },
  {
    value: "low",
    get label() {
      return t("provider.reasoning.low");
    },
  },
  {
    value: "medium",
    get label() {
      return t("provider.reasoning.medium");
    },
  },
  {
    value: "high",
    get label() {
      return t("provider.reasoning.high");
    },
  },
  {
    value: "max",
    get label() {
      return t("provider.reasoning.max");
    },
  },
] as const;

/**
 * 面板内的提供商草稿：`ModelProviderInput` 加上只在界面存在的编辑状态。
 *
 * `persisted` 决定获取模型/测试连接时是否带上 providerId（未保存的提供商
 * 核心不认识它的 id）；密钥三兄弟（draft/clear/show）描述“待写入”的意图，
 * 绝不回填已保存的密钥。
 */
export interface ProviderDraft extends ModelProviderInput {
  persisted: boolean;
  apiKeyConfigured: boolean;
  apiKeySource: ApiKeySource;
  available: boolean;
  apiKeyDraft: string;
  clearKey: boolean;
  showKey: boolean;
}

export type AddMode = "preset" | "custom";

/** 自定义提供商表单；只在添加区使用，提交时转成草稿。 */
export interface CustomProviderForm {
  label: string;
  kind: ModelProviderKind;
  model: string;
  baseUrl: string;
  apiKeyEnv: string;
}

/** 添加区自定义表单的初始值（OpenAI 兼容 + OPENAI_API_KEY）。 */
export const DEFAULT_CUSTOM_PROVIDER_FORM: CustomProviderForm = {
  label: "",
  kind: "openai_compatible",
  model: "",
  baseUrl: "",
  apiKeyEnv: "OPENAI_API_KEY",
};

/** 密钥状态的展示类名与文案（卡片上的圆点 + 说明）。 */
export interface CredentialState {
  className: string;
  text: string;
}

export function kindLabel(kind: ModelProviderKind): string {
  return KIND_LABELS[kind];
}

export function sourceLabel(source: ApiKeySource, apiKeyEnv: string): string {
  switch (source) {
    case "store":
      return t("provider.source.store");
    case "environment":
      return apiKeyEnv
        ? t("provider.source.envNamed", { name: apiKeyEnv })
        : t("provider.source.env");
    default:
      return t("provider.source.none");
  }
}

/** 去空白、去重并保留首次出现顺序；保存与候选合并都用这一份规则。 */
export function uniqueModels(values: string[]): string[] {
  const models: string[] = [];
  for (const value of values) {
    const cleaned = value.trim();
    if (cleaned && !models.includes(cleaned)) {
      models.push(cleaned);
    }
  }
  return models;
}

/** 服务端设置 → 草稿：密钥意图一律清空，模型列表为空时回填当前模型。 */
export function toDraft(provider: ModelProviderSettings): ProviderDraft {
  const enabledModels =
    provider.enabledModels.length > 0
      ? [...provider.enabledModels]
      : provider.model
        ? [provider.model]
        : [];
  return {
    id: provider.id,
    label: provider.label,
    kind: provider.kind,
    model: provider.model || enabledModels[0] || "",
    enabledModels,
    baseUrl: provider.baseUrl,
    apiKeyEnv: provider.apiKeyEnv,
    reasoningEffort: provider.reasoningEffort || DEFAULT_REASONING_EFFORT,
    visionEnabled: provider.visionEnabled ?? DEFAULT_VISION_ENABLED,
    persisted: true,
    apiKeyConfigured: provider.apiKeyConfigured,
    apiKeySource: provider.apiKeySource,
    available: provider.available,
    apiKeyDraft: "",
    clearKey: false,
    showKey: false,
  };
}

/** 在现有草稿中为新提供商分配 id：先试 kind，再试 kind-2、kind-3…… */
export function nextProviderId(
  kind: ModelProviderKind,
  drafts: ProviderDraft[],
): string {
  const used = new Set(drafts.map((draft) => draft.id));
  if (!used.has(kind)) {
    return kind;
  }
  let index = 2;
  while (used.has(`${kind}-${index}`)) {
    index += 1;
  }
  return `${kind}-${index}`;
}

/** 未保存的草稿统一从这里生成，避免密钥意图字段各写一份。 */
function draftFromInput(
  input: ModelProviderInput,
  drafts: ProviderDraft[],
): ProviderDraft {
  return {
    ...input,
    id: nextProviderId(input.kind, drafts),
    persisted: false,
    apiKeyConfigured: false,
    apiKeySource: "none",
    available: false,
    apiKeyDraft: "",
    clearKey: false,
    showKey: false,
  };
}

/** 内置预设 → 草稿；未知种类返回 null（不用兜底值伪造提供商）。 */
export function presetDraft(
  kind: ModelProviderKind,
  drafts: ProviderDraft[],
): ProviderDraft | null {
  const preset = MODEL_PROVIDER_PRESETS.find((item) => item.kind === kind);
  if (!preset) {
    return null;
  }
  return draftFromInput(
    {
      id: preset.kind,
      label: preset.label,
      kind: preset.kind,
      model: preset.model,
      enabledModels: [preset.model],
      baseUrl: preset.baseUrl,
      apiKeyEnv: preset.apiKeyEnv,
      reasoningEffort: DEFAULT_REASONING_EFFORT,
      visionEnabled: DEFAULT_VISION_ENABLED,
    },
    drafts,
  );
}

/** 某个种类的内置 Base URL；未知种类返回 null。 */
export function presetBaseUrl(kind: ModelProviderKind): string | null {
  return MODEL_PROVIDER_PRESETS.find((item) => item.kind === kind)?.baseUrl ?? null;
}

/** 追加一个空模型行；已经有空行时返回空补丁，避免堆积多个空行。 */
export function addModelRow(draft: ProviderDraft): Partial<ProviderDraft> {
  if (draft.enabledModels.some((value) => !value.trim())) {
    return {};
  }
  return {
    enabledModels: [...draft.enabledModels, ""],
    model: draft.model || "",
  };
}

/** 改名一行模型；改的正是当前模型时，当前模型跟着改名。 */
export function renameModelRow(
  draft: ProviderDraft,
  index: number,
  value: string,
): Partial<ProviderDraft> {
  const previous = draft.enabledModels[index] ?? "";
  const enabledModels = [...draft.enabledModels];
  enabledModels[index] = value;
  return {
    enabledModels,
    model: draft.model === previous ? value : draft.model,
  };
}

/** 删除一行模型；删掉的正是当前模型时回落到剩下的第一个模型。 */
export function removeModelRow(
  draft: ProviderDraft,
  index: number,
): Partial<ProviderDraft> {
  const removed = draft.enabledModels[index] ?? "";
  const enabledModels = draft.enabledModels.filter(
    (_value, position) => position !== index,
  );
  const remaining = uniqueModels(enabledModels);
  return {
    enabledModels,
    model: draft.model === removed ? (remaining[0] ?? "") : draft.model,
  };
}

/** 把行内单选落成当前模型。 */
export function chooseModel(model: string): Partial<ProviderDraft> {
  return { model };
}

/** 把候选模型并入模型列表；去重去空白，当前模型为空时取第一个。 */
export function addSelectedModels(
  draft: ProviderDraft,
  models: string[],
): Partial<ProviderDraft> | null {
  if (models.length === 0) {
    return null;
  }
  const enabledModels = uniqueModels([...draft.enabledModels, ...models]);
  return {
    enabledModels,
    model: draft.model || enabledModels[0] || "",
  };
}

/** 自定义表单的校验；返回可直接展示的错误文案，通过时返回 null。 */
export function validateCustomForm(form: CustomProviderForm): string | null {
  if (!form.model.trim()) {
    return t("error.provider.modelRequired");
  }
  if (form.kind !== "ollama" && !form.baseUrl.trim()) {
    return t("error.provider.baseUrlRequired");
  }
  return null;
}

/** 自定义表单 → 草稿；显示名称留空时回落到种类文案。 */
export function customDraft(
  form: CustomProviderForm,
  drafts: ProviderDraft[],
): ProviderDraft {
  const model = form.model.trim();
  return draftFromInput(
    {
      id: form.kind,
      label: form.label.trim() || kindLabel(form.kind),
      kind: form.kind,
      model,
      enabledModels: [model],
      baseUrl: form.baseUrl.trim(),
      apiKeyEnv: form.apiKeyEnv.trim(),
      reasoningEffort: DEFAULT_REASONING_EFFORT,
      visionEnabled: DEFAULT_VISION_ENABLED,
    },
    drafts,
  );
}

/** 草稿的密钥状态：待写入 / 待清除 / 本地端点 / 已配置 / 缺少密钥。 */
export function credentialState(draft: ProviderDraft): CredentialState {
  if (draft.apiKeyDraft.trim()) {
    return { className: "is-configured", text: t("provider.cred.pendingSave") };
  }
  if (draft.clearKey) {
    return { className: "is-missing", text: t("provider.cred.pendingClear") };
  }
  if (draft.kind === "ollama" && !draft.apiKeyEnv) {
    return { className: "is-configured", text: t("provider.cred.localNoKey") };
  }
  if (draft.apiKeyConfigured) {
    return { className: "is-configured", text: t("provider.cred.configured") };
  }
  return { className: "is-missing", text: t("provider.cred.missing") };
}

/**
 * 待保存载荷的校验：面板草稿与 Mock 桥接共用这一份规则，核心仍是最终权威。
 *
 * 覆盖两条旧路径的并集：id 形状、id 唯一、当前模型非空、当前模型必须属于
 * 已启用的模型列表、非 Ollama 必须有 Base URL，以及活动提供商与列表的一致性。
 * 文案沿用 Mock 桥接（对外错误消息不能变），逐条返回第一条错误。
 */
export function validateProviderInputs(
  providers: ModelProviderInput[],
  activeProvider: string,
): string | null {
  const ids = new Set<string>();
  for (const provider of providers) {
    const id = provider.id.trim();
    if (!/^[a-z][a-z0-9_-]{0,63}$/.test(id)) {
      return t("error.provider.invalidId", { id });
    }
    if (ids.has(id)) {
      return t("error.provider.duplicateId");
    }
    ids.add(id);
    const label = provider.label || id;
    const model = provider.model.trim();
    if (!model) {
      return t("error.provider.missingModel", { label });
    }
    const enabled = uniqueModels(provider.enabledModels);
    if (enabled.length > 0 && !enabled.includes(model)) {
      return t("error.provider.modelNotEnabled");
    }
    if (provider.kind !== "ollama" && !provider.baseUrl.trim()) {
      return t("error.provider.missingBaseUrl", { label });
    }
  }
  if (providers.length > 0 && !ids.has(activeProvider)) {
    return t("error.provider.activeNotFound");
  }
  if (providers.length === 0 && activeProvider) {
    return t("error.provider.activeWithoutProviders");
  }
  return null;
}

/**
 * 整表保存前的校验；返回第一条错误文案，通过时返回 null。
 *
 * 草稿先按保存规则构造成载荷，再交给唯一的 `validateProviderInputs`；
 * 活动提供商由保存流程用 `effectiveActiveProvider` 校正，草稿层不重复判断。
 */
export function validateDrafts(drafts: ProviderDraft[]): string | null {
  const inputs = toProviderInputs(drafts);
  return validateProviderInputs(inputs, effectiveActiveProvider(inputs, ""));
}

/**
 * 草稿 → 保存载荷：模型列表补上当前模型并去重，Base URL 去掉尾部斜杠。
 *
 * 默认显示名称与核心的回落规则一致（种类文案），避免保存出空标签。
 * `reasoningEffort` 总是显式提交（缺省 `auto`），旧草稿不会因缺字段被继承覆盖。
 */
export function toProviderInputs(drafts: ProviderDraft[]): ModelProviderInput[] {
  return drafts.map((draft) => {
    const enabledModels = uniqueModels([...draft.enabledModels, draft.model]);
    const model = draft.model.trim() || enabledModels[0] || "";
    return {
      id: draft.id,
      label: draft.label.trim() || kindLabel(draft.kind),
      kind: draft.kind,
      model,
      enabledModels,
      baseUrl: draft.baseUrl.trim().replace(/\/+$/, ""),
      apiKeyEnv: draft.apiKeyEnv.trim(),
      reasoningEffort: draft.reasoningEffort ?? DEFAULT_REASONING_EFFORT,
      visionEnabled: draft.visionEnabled ?? DEFAULT_VISION_ENABLED,
    };
  });
}

/** 保存时的活动提供商：失效或为空时回落到第一个，没有提供商则为空串。 */
export function effectiveActiveProvider(
  providers: ModelProviderInput[],
  activeId: string,
): string {
  if (!providers.length) {
    return "";
  }
  return activeId && providers.some((provider) => provider.id === activeId)
    ? activeId
    : providers[0].id;
}

/** 草稿与最近一次已保存模型设置相比是否存在未保存修改（不含仅界面可见的 showKey）。 */
export function isProviderDraftsDirty(
  drafts: ProviderDraft[],
  activeId: string,
  baseline: ModelSettings,
): boolean {
  if (activeId !== baseline.activeProvider) {
    return true;
  }
  const baseDrafts = baseline.providers.map(toDraft);
  if (drafts.length !== baseDrafts.length) {
    return true;
  }
  for (let i = 0; i < drafts.length; i += 1) {
    const draft = drafts[i];
    const base = baseDrafts[i];
    if (
      draft.id !== base.id ||
      draft.kind !== base.kind ||
      draft.label !== base.label ||
      draft.model !== base.model ||
      draft.baseUrl !== base.baseUrl ||
      draft.apiKeyEnv !== base.apiKeyEnv ||
      draft.reasoningEffort !== base.reasoningEffort ||
      draft.visionEnabled !== base.visionEnabled ||
      draft.clearKey ||
      draft.apiKeyDraft.trim() !== "" ||
      draft.enabledModels.length !== base.enabledModels.length ||
      draft.enabledModels.some((m, j) => m !== base.enabledModels[j])
    ) {
      return true;
    }
  }
  return false;
}

/**
 * 候选模型的可见子集：有关键词时按关键词过滤（含已添加项，用于全选），
 * 没有关键词时隐藏已加入模型列表的项。
 */
export function filterCandidates(
  candidates: string[],
  query: string,
  enabledModels: string[],
): string[] {
  const keyword = query.trim();
  if (!keyword) {
    return candidates.filter((candidate) => !enabledModels.includes(candidate));
  }
  const locale = getLocale();
  const needle = toLowerForLocale(keyword, locale);
  return candidates.filter((candidate) =>
    toLowerForLocale(candidate, locale).includes(needle),
  );
}
