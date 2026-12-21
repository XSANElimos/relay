import * as fs from "node:fs";
import * as path from "node:path";

const nonEmptyString = (description: string) => ({
  type: "string",
  minLength: 1,
  description,
});

function requireText(name: string, value: unknown): string {
  if (typeof value !== "string" || value.trim().length === 0) {
    throw new Error(`${name} 必须是非空字符串`);
  }
  return value;
}

const MAX_PRESENT_DEPTH = 4;
const MAX_PRESENT_NODES = 64;
const MAX_PRESENT_ENTRIES = 128;
const MAX_PRESENT_STRING_BYTES = 64 * 1024;
const MAX_PRESENT_VIEW_BYTES = 64 * 1024;
const MAX_PRESENT_SHORT_CHARS = 80;

function freeText(description: string, required = false) {
  return {
    type: "string",
    ...(required ? { minLength: 1 } : {}),
    maxLength: 65536,
    description: `${description}；禁止 NUL，UTF-8 编码不超过 64KiB`,
  };
}

function identifier(description: string, allowEmpty: boolean) {
  return {
    type: "string",
    ...(allowEmpty ? {} : { minLength: 1 }),
    maxLength: 80,
    pattern: allowEmpty
      ? "^[^\\r\\n\\u0000\\u2028\\u2029]*$"
      : "^[^\\r\\n\\u0000\\u2028\\u2029]+$",
    description: `${description}；最多 80 字符，必须单行且禁止 NUL`,
  };
}

const presentationLinkSchema = {
  type: "object",
  additionalProperties: false,
  required: ["id", "label"],
  properties: {
    id: identifier("条目内唯一的会话链接标识", false),
    label: identifier("面向用户的会话分工说明", false),
  },
};

const presentationItemSchema = {
  type: "object",
  additionalProperties: false,
  required: ["id", "title"],
  properties: {
    id: {
      ...identifier("全视图唯一标识", false),
      description:
        "全视图唯一且非空的稳定标识，最多 80 字符、单行、禁止 NUL；不得使用 host: 前缀",
    },
    workspace: identifier("稳定工作区名；空字符串代表全局", true),
    title: freeText("条目标题，必须非空", true),
    text: {
      ...freeText("条目正文，可省略，默认为空"),
      default: "",
    },
    active: {
      type: "boolean",
      default: false,
      description: "是否表示当前活动工作；proposal=true 时必须为 false",
    },
    proposal: {
      type: "boolean",
      default: false,
      description:
        "是否为独立建议；为 true 时不得同时 active、带 suggestion 或 links",
    },
    suggestion: freeText("普通工作条目可选的任务内建议；仅随任务显示，proposal=true 时必须为空"),
    links: {
      type: "array",
      items: presentationLinkSchema,
      default: [],
      description: "会话链接；同一条目下 link.id 必须唯一且非空",
    },
  },
};

function presentationNodeSchema(depth: number): object {
  const textNode = {
    type: "object",
    additionalProperties: false,
    required: ["kind", "text"],
    properties: {
      kind: { enum: ["text"] },
      text: freeText("纯文字内容，必须非空", true),
    },
  };
  const sectionNode = {
    type: "object",
    additionalProperties: false,
    required: ["kind", "title"],
    properties: {
      kind: { enum: ["section"] },
      title: freeText("分区标题，必须非空", true),
      dense: {
        type: "boolean",
        default: false,
        description: "是否使用紧凑显示",
      },
      entries: {
        type: "array",
        items: presentationItemSchema,
        maxItems: 128,
        default: [],
        description: "条目列表；整份视图的条目总数不超过 128",
      },
    },
  };
  if (depth >= MAX_PRESENT_DEPTH) {
    return { oneOf: [textNode, sectionNode] };
  }
  const columnsNode = {
    type: "object",
    additionalProperties: false,
    required: ["kind", "children"],
    properties: {
      kind: { enum: ["columns"] },
      children: {
        type: "array",
        minItems: 2,
        maxItems: 3,
        items: presentationNodeSchema(depth + 1),
        description: "2 至 3 个子节点",
      },
      weights: {
        type: "array",
        maxItems: 3,
        items: { type: "integer", minimum: 1, maximum: 100 },
        description:
          "可省略或为空；为空时两栏采用 58:42，其余等分。非空时必须与 children 等长，每项 1 至 100",
      },
    },
  };
  return { oneOf: [textNode, columnsNode, sectionNode] };
}

const presentationViewSchema = {
  type: "object",
  additionalProperties: false,
  required: ["nodes"],
  description:
    "完整工作台视图。只用于呈现，不携带执行语义，不改变任务、权限、预算、可见性或授权。每次提交全量替换。整份视图最多 64 个节点、128 个条目、总大小 64KiB，nodes 最多递归 4 层；无效帧由 Relay 忽略并保留最后有效帧。",
  properties: {
    position: {
      type: "string",
      enum: ["start", "end"],
      default: "end",
      description: "工作台位置，start 或 end，默认 end",
    },
    placeholder: {
      ...freeText("输入区占位文字，默认“跟 Relay 说…”"),
      default: "跟 Relay 说…",
    },
    nodes: {
      type: "array",
      maxItems: 64,
      items: presentationNodeSchema(1),
      description: "按顺序显示的顶层节点；整棵树最多 64 个节点、4 层",
    },
  },
};

type PresentationObject = Record<string, unknown>;

function presentationError(path: string, message: string): never {
  throw new Error(`relay_present 无效输入：${path} ${message}`);
}

function presentationObject(value: unknown, path: string): PresentationObject {
  if (typeof value !== "object" || value === null || Array.isArray(value)) {
    presentationError(path, "必须是对象");
  }
  return value as PresentationObject;
}

function presentationKeys(
  value: PresentationObject,
  allowed: readonly string[],
  path: string,
) {
  for (const key of Object.keys(value)) {
    if (!allowed.includes(key)) {
      presentationError(path, `不支持字段 “${key}”`);
    }
  }
}

function presentationRequired(
  value: PresentationObject,
  key: string,
  path: string,
): unknown {
  if (!Object.prototype.hasOwnProperty.call(value, key)) {
    presentationError(`${path}.${key}`, "是必填字段");
  }
  return value[key];
}

function presentationUtf8Bytes(value: string): number {
  let bytes = 0;
  for (let index = 0; index < value.length; index += 1) {
    const code = value.charCodeAt(index);
    if (code <= 0x7f) {
      bytes += 1;
    } else if (code <= 0x7ff) {
      bytes += 2;
    } else if (code >= 0xd800 && code <= 0xdbff) {
      const next =
        index + 1 < value.length ? value.charCodeAt(index + 1) : 0;
      if (next >= 0xdc00 && next <= 0xdfff) {
        bytes += 4;
        index += 1;
      } else {
        bytes += 3;
      }
    } else {
      bytes += 3;
    }
  }
  return bytes;
}

function presentationHasUnpairedSurrogate(value: string): boolean {
  for (let index = 0; index < value.length; index += 1) {
    const code = value.charCodeAt(index);
    if (code >= 0xd800 && code <= 0xdbff) {
      const next =
        index + 1 < value.length ? value.charCodeAt(index + 1) : 0;
      if (next < 0xdc00 || next > 0xdfff) {
        return true;
      }
      index += 1;
    } else if (code >= 0xdc00 && code <= 0xdfff) {
      return true;
    }
  }
  return false;
}

function presentationIsBlank(value: string): boolean {
  return /^\p{White_Space}*$/u.test(value);
}

function presentationText(
  value: unknown,
  path: string,
  required = false,
): string {
  if (typeof value !== "string") {
    presentationError(path, "必须是字符串");
  }
  if (presentationUtf8Bytes(value) > MAX_PRESENT_STRING_BYTES) {
    presentationError(path, `超过 ${MAX_PRESENT_STRING_BYTES} 字节上限`);
  }
  if (value.includes("\0")) {
    presentationError(path, "不能包含 NUL");
  }
  if (presentationHasUnpairedSurrogate(value)) {
    presentationError(path, "包含未配对的 Unicode 代理项");
  }
  if (required && presentationIsBlank(value)) {
    presentationError(path, "不能为空");
  }
  return value;
}

function presentationShortText(
  value: unknown,
  path: string,
  required: boolean,
): string {
  const text = presentationText(value, path, required);
  if (Array.from(text).length > MAX_PRESENT_SHORT_CHARS) {
    presentationError(path, `超过 ${MAX_PRESENT_SHORT_CHARS} 字符上限`);
  }
  if ([...text].some((character) => ["\r", "\n", "\u2028", "\u2029"].includes(character))) {
    presentationError(path, "必须是单行字符串");
  }
  return text;
}

function presentationBoolean(
  value: PresentationObject,
  key: string,
  path: string,
  fallback: boolean,
): boolean {
  if (!Object.prototype.hasOwnProperty.call(value, key)) {
    return fallback;
  }
  const field = value[key];
  if (typeof field !== "boolean") {
    presentationError(`${path}.${key}`, "必须是布尔值");
  }
  return field;
}

interface PresentationBudget {
  nodes: number;
  entries: number;
  itemIds: Set<string>;
}

function presentationLink(value: unknown, path: string): PresentationObject {
  const link = presentationObject(value, path);
  presentationKeys(link, ["id", "label"], path);
  const id = presentationShortText(
    presentationRequired(link, "id", path),
    `${path}.id`,
    true,
  );
  const label = presentationShortText(
    presentationRequired(link, "label", path),
    `${path}.label`,
    true,
  );
  return { id, label };
}

function presentationItem(
  value: unknown,
  path: string,
  budget: PresentationBudget,
): PresentationObject {
  const item = presentationObject(value, path);
  presentationKeys(
    item,
    [
      "id",
      "workspace",
      "title",
      "text",
      "active",
      "proposal",
      "suggestion",
      "links",
    ],
    path,
  );
  const id = presentationShortText(
    presentationRequired(item, "id", path),
    `${path}.id`,
    true,
  );
  if (id.startsWith("host:")) {
    presentationError(`${path}.id`, "禁止使用 host: 前缀");
  }
  if (budget.itemIds.has(id)) {
    presentationError(`${path}.id`, `在全视图中重复：“${id}”`);
  }
  budget.itemIds.add(id);

  const workspace = Object.prototype.hasOwnProperty.call(item, "workspace")
    ? presentationShortText(item.workspace, `${path}.workspace`, false)
    : "";
  const title = presentationText(
    presentationRequired(item, "title", path),
    `${path}.title`,
    true,
  );
  const text = Object.prototype.hasOwnProperty.call(item, "text")
    ? presentationText(item.text, `${path}.text`)
    : "";
  const active = presentationBoolean(item, "active", path, false);
  const proposal = presentationBoolean(item, "proposal", path, false);
  const suggestion = Object.prototype.hasOwnProperty.call(item, "suggestion")
    ? presentationText(item.suggestion, `${path}.suggestion`)
    : "";

  const rawLinks = Object.prototype.hasOwnProperty.call(item, "links")
    ? item.links
    : [];
  if (!Array.isArray(rawLinks)) {
    presentationError(`${path}.links`, "必须是数组");
  }
  if (proposal && (active || suggestion.length !== 0 || rawLinks.length !== 0)) {
    presentationError(path, "proposal=true 时不能 active、带 suggestion 或 links");
  }

  const linkIds = new Set<string>();
  const links = rawLinks.map((link, index) => {
    const normalized = presentationLink(link, `${path}.links[${index}]`);
    const linkId = normalized.id as string;
    if (linkIds.has(linkId)) {
      presentationError(
        `${path}.links[${index}].id`,
        `在同一条目下重复：“${linkId}”`,
      );
    }
    linkIds.add(linkId);
    return normalized;
  });

  return {
    id,
    workspace,
    title,
    text,
    active,
    proposal,
    suggestion,
    links,
  };
}

function presentationNode(
  value: unknown,
  path: string,
  depth: number,
  budget: PresentationBudget,
): PresentationObject {
  if (depth > MAX_PRESENT_DEPTH) {
    presentationError(path, `nodes 递归深度超过 ${MAX_PRESENT_DEPTH} 层上限`);
  }
  budget.nodes += 1;
  if (budget.nodes > MAX_PRESENT_NODES) {
    presentationError(path, `节点总数超过 ${MAX_PRESENT_NODES} 上限`);
  }

  const node = presentationObject(value, path);
  const kind = presentationRequired(node, "kind", path);
  if (typeof kind !== "string") {
    presentationError(`${path}.kind`, "必须是字符串");
  }

  if (kind === "text") {
    presentationKeys(node, ["kind", "text"], path);
    const text = presentationText(
      presentationRequired(node, "text", path),
      `${path}.text`,
      true,
    );
    return { kind: "text", text };
  }

  if (kind === "columns") {
    presentationKeys(node, ["kind", "children", "weights"], path);
    const rawChildren = presentationRequired(node, "children", path);
    if (!Array.isArray(rawChildren)) {
      presentationError(`${path}.children`, "必须是数组");
    }
    if (rawChildren.length < 2 || rawChildren.length > 3) {
      presentationError(`${path}.children`, "必须包含 2 到 3 个子节点");
    }

    let weights: number[];
    if (
      Object.prototype.hasOwnProperty.call(node, "weights") &&
      (!Array.isArray(node.weights) || node.weights.length !== 0)
    ) {
      if (!Array.isArray(node.weights)) {
        presentationError(`${path}.weights`, "必须是数组");
      }
      if (node.weights.length !== rawChildren.length) {
        presentationError(`${path}.weights`, "必须为空或与 children 等长");
      }
      weights = node.weights.map((weight, index) => {
        if (
          typeof weight !== "number" ||
          !Number.isInteger(weight) ||
          weight < 1 ||
          weight > 100
        ) {
          presentationError(
            `${path}.weights[${index}]`,
            "必须是 1 到 100 的整数",
          );
        }
        return weight;
      });
    } else {
      weights =
        rawChildren.length === 2 ? [58, 42] : [1, 1, 1];
    }

    const children = rawChildren.map((child, index) =>
      presentationNode(
        child,
        `${path}.children[${index}]`,
        depth + 1,
        budget,
      ),
    );
    return { kind: "columns", children, weights };
  }

  if (kind === "section") {
    presentationKeys(node, ["kind", "title", "dense", "entries"], path);
    const title = presentationText(
      presentationRequired(node, "title", path),
      `${path}.title`,
      true,
    );
    const dense = presentationBoolean(node, "dense", path, false);
    const rawEntries = Object.prototype.hasOwnProperty.call(node, "entries")
      ? node.entries
      : [];
    if (!Array.isArray(rawEntries)) {
      presentationError(`${path}.entries`, "必须是数组");
    }
    budget.entries += rawEntries.length;
    if (budget.entries > MAX_PRESENT_ENTRIES) {
      presentationError(path, `条目总数超过 ${MAX_PRESENT_ENTRIES} 上限`);
    }
    const entries = rawEntries.map((entry, index) =>
      presentationItem(entry, `${path}.entries[${index}]`, budget),
    );
    return { kind: "section", title, dense, entries };
  }

  presentationError(`${path}.kind`, `未知节点类型 “${kind}”`);
}

function validatePresentationView(value: unknown): PresentationObject {
  const view = presentationObject(value, "view");
  presentationKeys(view, ["position", "placeholder", "nodes"], "view");

  const position = Object.prototype.hasOwnProperty.call(view, "position")
    ? view.position
    : "end";
  if (position !== "start" && position !== "end") {
    presentationError("view.position", "只能是 start 或 end");
  }

  const placeholder = Object.prototype.hasOwnProperty.call(view, "placeholder")
    ? presentationText(view.placeholder, "view.placeholder")
    : "跟 Relay 说…";

  const rawNodes = presentationRequired(view, "nodes", "view");
  if (!Array.isArray(rawNodes)) {
    presentationError("view.nodes", "必须是数组");
  }
  const budget: PresentationBudget = {
    nodes: 0,
    entries: 0,
    itemIds: new Set<string>(),
  };
  const nodes = rawNodes.map((node, index) =>
    presentationNode(node, `view.nodes[${index}]`, 1, budget),
  );
  const normalized = { position, placeholder, nodes };
  const encoded = JSON.stringify(normalized);
  if (
    encoded === undefined ||
    presentationUtf8Bytes(encoded) > MAX_PRESENT_VIEW_BYTES
  ) {
    presentationError(
      "view",
      `总大小超过 ${MAX_PRESENT_VIEW_BYTES} 字节上限`,
    );
  }
  return normalized;
}

export default function relayExtension(pi: any) {
  pi.registerTool({
    name: "relay_suggest",
    label: "提出建议",
    description:
      "向用户提出一条独立建议，说明观察依据、可能影响和可选做法。建议不会改变任务、权限、预算，也不表示用户已经同意执行。",
    promptSnippet: "向用户提出一条有依据的独立建议",
    parameters: {
      type: "object",
      additionalProperties: false,
      required: ["basis", "impact", "proposal"],
      properties: {
        basis: nonEmptyString("观察依据；区分事实与推断"),
        impact: nonEmptyString("这条建议可能带来的影响"),
        proposal: nonEmptyString("建议用户考虑的做法；不是已获授权的动作"),
      },
    },
    async execute(
      _toolCallId: string,
      params: {
        basis?: unknown;
        impact?: unknown;
        proposal?: unknown;
      },
    ) {
      const basis = requireText("basis", params.basis);
      const impact = requireText("impact", params.impact);
      const proposal = requireText("proposal", params.proposal);
      return {
        content: [
          {
            type: "text",
            text: "建议已记录，仅供用户阅读；提出建议不会改变权限，也不表示用户同意执行。",
          },
        ],
        details: { basis, impact, proposal },
      };
    },
  });

  pi.registerTool({
    name: "relay_wake",
    label: "预约复核",
    description:
      "申请一次有具体理由的延迟复核。只有用户在 Relay 点击“允许一次”后，到期且 Pi 空闲时才会发送一条明确标为非用户授权的系统提醒；不会自动同意、覆盖已有预约或续约。",
    promptSnippet: "在有具体理由时预约一次未来复核",
    parameters: {
      type: "object",
      additionalProperties: false,
      required: ["reason", "delay_seconds"],
      properties: {
        reason: nonEmptyString("需要未来复核的具体理由"),
        delay_seconds: {
          type: "integer",
          minimum: 1,
          description: "延迟秒数，必须是正整数",
        },
      },
    },
    async execute(
      _toolCallId: string,
      params: {
        reason?: unknown;
        delay_seconds?: unknown;
      },
    ) {
      const reason = requireText("reason", params.reason);
      if (
        typeof params.delay_seconds !== "number" ||
        !Number.isSafeInteger(params.delay_seconds) ||
        params.delay_seconds <= 0
      ) {
        throw new Error("delay_seconds 必须是正整数");
      }
      return {
        content: [
          {
            type: "text",
            text: "唤醒请求已记录。用户点击“允许一次”后，到期且 Pi 空闲时才会发送一次系统提醒；预约不是用户授权。",
          },
        ],
        details: {
          reason,
          delay_seconds: params.delay_seconds,
        },
      };
    },
  });

  pi.registerTool({
    name: "relay_present",
    label: "提交工作台视图请求",
    description:
      "以唯一参数 view 提交一份完整的工作台视图，只改变管理模型的呈现方式，不改变任务、权限、预算或执行状态，也不表示用户已授权或同意。适合用 text、columns、section 组织全局进展、任务、普通工作内建议与会话分工；独立建议继续用 relay_suggest 展示。每次全量替换。执行时会先按 Relay 的规则校验，无效输入直接返回错误且不会提交。成功只表示视图请求已提交，不表示画面已经更新。重连重开时恢复历史最新有效帧。",
    promptSnippet: "用 relay_present 提交完整工作台视图",
    promptGuidelines: [
      "调用 relay_present 时必须提供单个 view 对象，包含 nodes，可选 position(start/end) 与 placeholder。",
      "nodes 仅能使用 text、columns、section。columns 有 2 到 3 个子节点；weights 省略时两栏为 58:42、其余等分，显式 weights 与子节点等长且每项为 1 到 100。",
      "整份视图最多 4 层、64 个节点、128 个条目、64KiB；条目 id 全视图唯一且不得使用 host: 前缀，link.id 在同一条目内唯一。",
      "proposal=true 的条目不能再设 active、suggestion 或 links。视图没有执行语义，不要用它声称权限、任务、预算或外部结果已经改变。",
    ],
    parameters: {
      type: "object",
      additionalProperties: false,
      required: ["view"],
      properties: {
        view: presentationViewSchema,
      },
    },
    async execute(_toolCallId: string, params: { view?: unknown }) {
      const parameters = presentationObject(params, "工具参数");
      presentationKeys(parameters, ["view"], "工具参数");
      const view = validatePresentationView(
        presentationRequired(parameters, "view", "工具参数"),
      );
      return {
        content: [
          {
            type: "text",
            text: "已提交工作台视图请求，仅用于呈现。",
          },
        ],
        details: { view },
      };
    },
  });

  pi.registerTool({
    name: "relay_read", label: "读取资料",
    description: "只读工作区相对路径下的目录或 UTF-8 文本，或读取按逻辑名称保存的文本及历史版本。空参分页列出根目录文件与已保存物的当前版本；path 与 name 互斥。",
    promptSnippet: "按需读取工作区资料或已保存文本，空参查看可用内容",
    parameters: { type: "object", additionalProperties: false, properties: {
      path: { type: "string", minLength: 1, description: "工作区内的相对路径；根用 . 或省略，不得是链接或隐藏路径" },
      name: { type: "string", minLength: 1, maxLength: 240, description: "已保存文本的逻辑名称；与 path 互斥" },
      version: { type: "integer", minimum: 1, description: "已保存文本的正整数版本号；省略读取最新版本" },
      offset: { type: "integer", minimum: 0, description: "分页起始偏移，默认 0；目录每页 50 项，文本每页 16384 个 Unicode 字符" },
    }},
    async execute(_toolCallId: string, params: any, signal?: any) {
      try {
        relayAbort(signal);
        const input = relayObject(params);
        relayKeys(input, ["path", "name", "version", "offset"]);
        const usePath = relayPresent(input, "path"), useName = relayPresent(input, "name");
        if (usePath && useName) relayIssue("参数无效", "path 与 name 不能同时使用");
        if (relayPresent(input, "version") && !useName) relayIssue("参数无效", "version 只能与 name 一起使用");
        const offset = input.offset === undefined ? 0 : relayUint(input.offset, "offset", 0);
        const version = relayPresent(input, "version") ? relayUint(input.version, "version", 1) : undefined;
        const name = useName ? relayLogicalName(input.name) : undefined;
        const segments = usePath ? relayPath(input.path) : [];
        const home = relayHome();
        relayAbort(signal);
        if (name !== undefined) {
          const before = relayStorage(home.root);
          if (!before) relayIssue("缺失", "未找到保存物");
          const db = await relayOpenDb(home.root, true, signal, before);
          try {
            const saved = relayReadSaved(db, name, version);
            return relayJson({ name, version: saved.version, ...relayTextPage(saved.content, offset) });
          } finally { relayClose(db); }
        }
        const target = relayInspect(home.workspace, segments, signal);
        if (target.kind === "file") return relayJson({ path: segments.join("/"), ...relayTextPage(relayReadFile(target, signal), offset) });
        const page = relayFilePage(relayList(home.workspace, segments, signal), offset);
        if (segments.length) {
          return relayJson({ path: segments.join("/"), files: page.files, offset,
            ...(page.more ? { nextOffset: offset + RELAY_DIR_PAGE } : {}) });
        }
        const before = relayStorage(home.root);
        let saved: { saved: Array<{ name: string; version: number }>; more: boolean } = { saved: [], more: false };
        if (before) {
          const db = await relayOpenDb(home.root, true, signal, before);
          try { saved = relaySavedPage(db, offset); } finally { relayClose(db); }
        }
        return relayJson({ path: ".", files: page.files, saved: saved.saved, offset,
          ...(page.more || saved.more ? { nextOffset: offset + RELAY_DIR_PAGE } : {}) });
      } catch (error) { throw relayFailure("relay_read", error); }
    },
  });

  pi.registerTool({
    name: "relay_save", label: "保存文本",
    description: "按逻辑名称追加保存任意 UTF-8 文本。更新必须提供当前版本号作为 base，默认 0 仅新建；冲突不修改并报告当前版本。旧版本保留可读。",
    promptSnippet: "按需追加保存文本，并在更新时提供当前版本",
    parameters: { type: "object", additionalProperties: false, required: ["name", "content"], properties: {
      name: { type: "string", minLength: 1, maxLength: 240, description: "任意逻辑名称，不超过 240 个 Unicode 字符且不含控制符" },
      content: { type: "string", description: "任意 UTF-8 文本，不含 NUL，编码后不超过 64KiB" },
      base: { type: "integer", minimum: 0, description: "更新所基于的当前版本号；默认 0 仅新建，不会覆盖旧版本" },
    }},
    async execute(_toolCallId: string, params: any, signal?: any) {
      try {
        relayAbort(signal);
        const input = relayObject(params);
        relayKeys(input, ["name", "content", "base"]);
        const name = relayLogicalName(input.name), content = relayContent(input.content);
        const base = input.base === undefined ? 0 : relayUint(input.base, "base", 0);
        const home = relayHome();
        relayAbort(signal);
        const before = relayStorage(home.root);
        if (!before && base !== 0) relayIssue("版本冲突", "当前版本为 0");
        const db = await relayOpenDb(home.root, false, signal, before);
        try {
          const hasTable = relayHasSavedTable(db);
          const current = hasTable ? relayMaxVersion(db, name) : 0;
          if (current !== base) relayIssue("版本冲突", `当前版本为 ${current}`);
          if (!hasTable) {
            relayAbort(signal);
            db.exec("CREATE TABLE IF NOT EXISTS saved (name TEXT, version INTEGER, content TEXT, PRIMARY KEY(name,version))");
          }
          if (current >= Number.MAX_SAFE_INTEGER) relayIssue("超限", "版本号已达上限");
          relayAbort(signal);
          try {
            const result = db.prepare("INSERT INTO saved (name,version,content) VALUES (?,?,?)").run(name, current + 1, content);
            if (Number(result.changes) !== 1) throw new Error("unexpected insert count");
          } catch (error) {
            if (relayConstraint(error)) relayIssue("版本冲突", `当前版本为 ${relayMaxVersion(db, name)}`);
            throw error;
          }
          return relayJson({ name, version: current + 1 });
        } finally { relayClose(db); }
      } catch (error) { throw relayFailure("relay_save", error); }
    },
  });
}

const RELAY_DIR_PAGE = 50, RELAY_TEXT_PAGE = 16384, RELAY_FILE_BYTES = 1024 * 1024;
const RELAY_SAVE_BYTES = 64 * 1024, RELAY_NAME_CHARS = 240;
const RELAY_RESERVED = /^(?:con|prn|aux|nul|com[1-9¹²³]|lpt[1-9¹²³]|conin\$|conout\$|clock\$)$/i;
class RelayIssue extends Error {}
let relaySqliteModule: Promise<any> | undefined;

function relayIssue(category: string, detail: string): never { throw new RelayIssue(`${category}：${detail}`); }
function relayFailure(tool: string, error: unknown): Error {
  return error instanceof RelayIssue ? new Error(`${tool} ${error.message}`) : new Error(`${tool} 操作失败：资源暂时不可用`);
}
function relayAbort(signal: any) { if (signal?.aborted) relayIssue("已中止", "工具调用已取消"); }
function relayJson(result: Record<string, unknown>) { return { content: [{ type: "text", text: JSON.stringify(result) }] }; }
function relayObject(value: unknown): Record<string, unknown> {
  if (typeof value !== "object" || value === null || Array.isArray(value)) relayIssue("参数无效", "参数必须是对象");
  return value as Record<string, unknown>;
}
function relayKeys(value: Record<string, unknown>, allowed: readonly string[]) {
  if (Object.keys(value).some((key) => !allowed.includes(key))) relayIssue("参数无效", "包含不支持的字段");
}
function relayPresent(value: Record<string, unknown>, key: string): boolean {
  return Object.prototype.hasOwnProperty.call(value, key) && value[key] !== undefined;
}
function relayText(value: unknown, field: string): string {
  if (typeof value !== "string" || presentationHasUnpairedSurrogate(value)) relayIssue("参数无效", `${field} 必须是有效的 Unicode 字符串`);
  return value;
}
function relayUint(value: unknown, field: string, min: number): number {
  if (typeof value !== "number" || !Number.isSafeInteger(value) || value < min) relayIssue("参数无效", `${field} 必须是${min ? "正" : "非负"}整数`);
  return value;
}
function relayValidName(name: string): boolean {
  return name.length > 0 && Array.from(name).length <= RELAY_NAME_CHARS && !/\p{Cc}|[\u2028\u2029]/u.test(name) && !presentationHasUnpairedSurrogate(name);
}
function relayLogicalName(value: unknown): string {
  const name = relayText(value, "name");
  if (Array.from(name).length > RELAY_NAME_CHARS) relayIssue("超限", `name 超过 ${RELAY_NAME_CHARS} 个 Unicode 字符`);
  if (!relayValidName(name)) relayIssue("参数无效", "name 必须非空且不含控制符");
  return name;
}
function relayContent(value: unknown): string {
  const content = relayText(value, "content");
  if (content.includes("\0")) relayIssue("参数无效", "content 不能包含 NUL");
  if (Buffer.byteLength(content, "utf8") > RELAY_SAVE_BYTES) relayIssue("超限", "content 超过 64KiB");
  return content;
}
function relaySegmentOk(segment: string): boolean {
  if (!segment || segment.startsWith(".") || /[\\/:]/.test(segment) || /[\u0000-\u001f\u007f-\u009f]/u.test(segment) ||
      presentationHasUnpairedSurrogate(segment) || /[ .]$/u.test(segment)) return false;
  return !RELAY_RESERVED.test(segment.split(".", 1)[0].replace(/ +$/u, ""));
}
function relayPath(value: unknown): string[] {
  const raw = relayText(value, "path");
  if (raw === ".") return [];
  if (!raw || raw.includes("\0") || path.win32.isAbsolute(raw) || path.posix.isAbsolute(raw) || /^[\\/]/.test(raw)) {
    relayIssue("越界", "path 必须是工作区内的相对路径");
  }
  const segments = raw.split(/[\\/]/);
  if (segments[0] === ".") segments.shift();
  if (segments[segments.length - 1] === "") segments.pop();
  if (!segments.every(relaySegmentOk)) relayIssue("越界", "path 包含不允许的段或字符");
  return segments;
}
function relaySamePath(left: string, right: string): boolean {
  return process.platform === "win32" ? left.toLowerCase() === right.toLowerCase() : left === right;
}
function relayNeed<T>(run: () => T): T {
  try { return run(); } catch (error: any) {
    if (error?.code === "ENOENT" || error?.code === "ENOTDIR") relayIssue("缺失", "目标不存在");
    throw error;
  }
}
function relayHome(): { root: string; workspace: string } {
  const raw = process.env.RELAY_HOME;
  if (typeof raw !== "string" || !raw || raw.includes("\0") || !path.isAbsolute(raw)) relayIssue("越界", "RELAY_HOME 必须是绝对路径");
  const root = relayNeed(() => fs.realpathSync.native(raw));
  if (!fs.statSync(root).isDirectory()) relayIssue("越界", "RELAY_HOME 必须是目录");
  const rawWorkspace = process.env.RELAY_WORKSPACE;
  if (typeof rawWorkspace !== "string" || !rawWorkspace || rawWorkspace.includes("\0") || !path.isAbsolute(rawWorkspace)) {
    relayIssue("越界", "RELAY_WORKSPACE 必须是已设置的绝对路径");
  }
  const expected = rawWorkspace, stat = relayNeed(() => fs.lstatSync(expected, { bigint: true }));
  if (stat.isSymbolicLink() || !stat.isDirectory()) relayIssue("越界", "工作区必须是真实非链接目录");
  const workspace = relayNeed(() => fs.realpathSync.native(expected)), cwd = relayNeed(() => fs.realpathSync.native(process.cwd()));
  if (!relaySamePath(workspace, expected)) relayIssue("越界", "工作区发生跳转或别名");
  if (!relaySamePath(cwd, workspace)) relayIssue("越界", "当前工作目录与 RELAY_WORKSPACE 不一致");
  return { root, workspace };
}
function relayInspect(workspace: string, segments: string[], signal: any): { kind: "dir"; abs: string } | { kind: "file"; abs: string; stat: any } {
  let current = workspace;
  for (let index = 0; index < segments.length; index += 1) {
    relayAbort(signal);
    const next = path.join(current, segments[index]), expected = path.join(workspace, ...segments.slice(0, index + 1));
    const stat = relayNeed(() => fs.lstatSync(next, { bigint: true }));
    if (stat.isSymbolicLink()) relayIssue("越界", "路径不能包含链接");
    const real = relayNeed(() => fs.realpathSync.native(next));
    if (!relaySamePath(real, expected)) relayIssue("越界", "路径发生跳转或别名");
    if (index < segments.length - 1) { if (!stat.isDirectory()) relayIssue("缺失", "上级路径不是目录"); }
    else if (stat.isDirectory()) return { kind: "dir", abs: real };
    else if (!stat.isFile() || stat.nlink !== 1n) relayIssue("越界", "目标必须是非链接、无硬链接的普通文件或目录");
    else if (stat.size > BigInt(RELAY_FILE_BYTES)) relayIssue("超限", "文件超过 1MiB");
    else return { kind: "file", abs: real, stat };
    current = real;
  }
  return { kind: "dir", abs: workspace };
}
function relayReadFile(target: { abs: string; stat: any }, signal: any): string {
  let fd: number | undefined;
  try {
    const before = target.stat;
    fd = fs.openSync(target.abs, fs.constants.O_RDONLY | (fs.constants.O_NOFOLLOW ?? 0));
    relayAbort(signal);
    if (!relaySamePath(fs.realpathSync.native(target.abs), target.abs)) relayIssue("越界", "文件发生跳转或别名");
    const opened = fs.fstatSync(fd, { bigint: true });
    if (!opened.isFile() || opened.nlink !== 1n || opened.dev !== before.dev || opened.ino !== before.ino || opened.size !== before.size) {
      relayIssue("越界", "文件在打开时发生变化");
    }
    if (opened.size > BigInt(RELAY_FILE_BYTES)) relayIssue("超限", "文件超过 1MiB");
    const buffer = Buffer.allocUnsafe(RELAY_FILE_BYTES + 1);
    let total = 0;
    while (total <= RELAY_FILE_BYTES) {
      relayAbort(signal);
      const read = fs.readSync(fd, buffer, total, Math.min(65536, RELAY_FILE_BYTES + 1 - total), total);
      if (read === 0) break;
      total += read;
    }
    if (total > RELAY_FILE_BYTES) relayIssue("超限", "文件超过 1MiB");
    const closed = fs.fstatSync(fd, { bigint: true });
    if (closed.dev !== opened.dev || closed.ino !== opened.ino || closed.size !== opened.size || closed.nlink !== opened.nlink) {
      relayIssue("越界", "文件在读取时发生变化");
    }
    let text: string;
    try { text = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(buffer.subarray(0, total)); }
    catch { relayIssue("越界", "文件不是有效 UTF-8"); }
    if (text.includes("\0")) relayIssue("越界", "文件包含 NUL");
    relayAbort(signal);
    return text;
  } finally {
    if (fd !== undefined) try { fs.closeSync(fd); } catch {}
  }
}
function relayList(workspace: string, segments: string[], signal: any): string[] {
  const directory = path.join(workspace, ...segments), files: string[] = [];
  for (const name of fs.readdirSync(directory)) {
    relayAbort(signal);
    if (!relaySegmentOk(name)) continue;
    const abs = path.join(directory, name);
    let stat: any, real: string;
    try { stat = fs.lstatSync(abs, { bigint: true }); } catch { continue; }
    if (stat.isSymbolicLink()) continue;
    try { real = fs.realpathSync.native(abs); } catch { continue; }
    if (!relaySamePath(real, path.join(workspace, ...segments, name))) continue;
    if (stat.isDirectory()) files.push(`${name}/`);
    else if (stat.isFile() && stat.nlink === 1n && stat.size <= BigInt(RELAY_FILE_BYTES)) files.push(name);
  }
  return files.sort();
}
function relayFilePage(files: string[], offset: number): { files: string[]; more: boolean } {
  const end = Math.min(files.length, offset + RELAY_DIR_PAGE);
  return { files: files.slice(offset, end), more: end < files.length };
}
function relayTextPage(content: string, offset: number): { content: string; offset: number; nextOffset?: number } {
  const chars = Array.from(content), end = Math.min(chars.length, offset + RELAY_TEXT_PAGE);
  return { content: chars.slice(offset, end).join(""), offset, ...(end < chars.length ? { nextOffset: end } : {}) };
}
function relayStoredFile(root: string, name: string): any | null {
  const abs = path.join(root, name);
  let stat: any;
  try { stat = fs.lstatSync(abs, { bigint: true }); } catch (error: any) {
    if (error?.code === "ENOENT") return null;
    throw error;
  }
  if (stat.isSymbolicLink() || !stat.isFile() || stat.nlink !== 1n) relayIssue("越界", "保存区文件必须是单链普通文件");
  if (!relaySamePath(fs.realpathSync.native(abs), abs)) relayIssue("越界", "保存区文件发生跳转或别名");
  return stat;
}
function relayStorage(root: string): any | null {
  const main = relayStoredFile(root, "work.sqlite");
  for (const suffix of ["-journal", "-wal", "-shm"]) relayStoredFile(root, `work.sqlite${suffix}`);
  return main;
}
function relayLoadSqlite(): Promise<any> {
  relaySqliteModule ??= import("node:sqlite");
  return relaySqliteModule;
}
async function relayOpenDb(root: string, readOnly: boolean, signal: any, before: any): Promise<any> {
  if (readOnly && !before) return null;
  relayAbort(signal);
  const sqlite = await relayLoadSqlite();
  relayAbort(signal);
  let db: any;
  const file = path.join(root, "work.sqlite");
  try {
    db = readOnly ? new sqlite.DatabaseSync(file, { readOnly: true }) : new sqlite.DatabaseSync(file);
    const after = relayStorage(root);
    if (!after || (before && (after.dev !== before.dev || after.ino !== before.ino))) relayIssue("越界", "保存区文件在打开时发生变化");
    return db;
  } catch (error) { if (db) relayClose(db); throw error; }
}
function relayClose(db: any) { if (db) try { db.close(); } catch {} }
function relayHasSavedTable(db: any): boolean {
  return db.prepare("SELECT 1 AS present FROM sqlite_master WHERE type='table' AND name='saved'").get() !== undefined;
}
function relaySavedPage(db: any, offset: number): { saved: Array<{ name: string; version: number }>; more: boolean } {
  if (!db || !relayHasSavedTable(db)) return { saved: [], more: false };
  const rows = db.prepare("SELECT name, MAX(version) AS version FROM saved GROUP BY name ORDER BY name LIMIT ? OFFSET ?").all(RELAY_DIR_PAGE + 1, offset);
  const saved = rows.slice(0, RELAY_DIR_PAGE).map((row: any) => {
    if (typeof row.name !== "string" || !relayValidName(row.name) || typeof row.version !== "number" || !Number.isSafeInteger(row.version) || row.version < 1) {
      relayIssue("越界", "保存区元数据无效");
    }
    return { name: row.name, version: row.version };
  });
  return { saved, more: rows.length > RELAY_DIR_PAGE };
}
function relayReadSaved(db: any, name: string, version?: number): { content: string; version: number } {
  if (!db || !relayHasSavedTable(db)) relayIssue("缺失", "未找到保存物");
  const row = version === undefined
    ? db.prepare("SELECT content, version FROM saved WHERE name=? ORDER BY version DESC LIMIT 1").get(name)
    : db.prepare("SELECT content, version FROM saved WHERE name=? AND version=?").get(name, version);
  if (!row) relayIssue("缺失", version === undefined ? "未找到保存物" : `未找到版本 ${version}`);
  if (typeof row.content !== "string" || typeof row.version !== "number" || !Number.isSafeInteger(row.version) || row.version < 1 ||
      row.content.includes("\0") || presentationHasUnpairedSurrogate(row.content)) relayIssue("越界", "保存内容无效");
  if (Buffer.byteLength(row.content, "utf8") > RELAY_SAVE_BYTES) relayIssue("超限", "保存内容超过 64KiB");
  return { content: row.content, version: row.version };
}
function relayMaxVersion(db: any, name: string): number {
  const row = db.prepare("SELECT COALESCE(MAX(version),0) AS current FROM saved WHERE name=?").get(name);
  if (typeof row?.current !== "number" || !Number.isSafeInteger(row.current) || row.current < 0) relayIssue("越界", "保存区版本状态无效");
  return row.current;
}
function relayConstraint(error: unknown): boolean {
  const value = error as any;
  return (typeof value?.errcode === "number" && (value.errcode & 0xff) === 19) ||
    (typeof value?.errstr === "string" && value.errstr.toLowerCase().includes("constraint")) ||
    (typeof value?.message === "string" && value.message.toLowerCase().includes("constraint failed"));
}
