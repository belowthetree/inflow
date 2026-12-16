export const zhErrors = {
  "error.coreRequestFailed": "桌面核心请求失败：{command}",
  "error.secret.no_secret": "这条记录没有保存密码",
  "error.secret.decrypt_failed": "密码解密失败，数据可能被改动",
  "error.secret.key_unavailable": "本机保险箱密钥不可用",
  "error.secret.fallback": "无法读取密码。",

  "error.memory.not_found": "条目不存在或已被遗忘",
  "error.memory.suppressed": "该主题已被遗忘",
  "error.memory.invalid_ref": "引用已失效",
  "error.memory.cursor_expired": "列表已过期，请重新加载",
  "error.memory.confirmation_required": "确认已过期，请重新发起",
  "error.memory.revision_conflict": "条目已被修改，请重新读取",
  "error.memory.validation.settings": "记忆设置至少需要改动一项。",
  "error.memory.validation.limit": "条目数量必须是 1–100 的整数。",
  "error.memory.validation.operation": "不支持的一次性确认操作。",
  "error.memory.validation.action": "不支持的反馈动作。",
  "error.memory.validation.confirmed_tools": "Agent 写工具不在允许名单内。",

  "error.provider.modelRequired": "请填写自定义提供商的模型。",
  "error.provider.baseUrlRequired": "自定义提供商需要 Base URL。",
  "error.provider.invalidId": "提供商 id 非法：{id}",
  "error.provider.duplicateId": "提供商 id 不能重复。",
  "error.provider.missingModel": "提供商「{label}」还没有模型。",
  "error.provider.modelNotEnabled": "当前模型必须属于已启用的模型列表。",
  "error.provider.missingBaseUrl": "提供商「{label}」缺少 Base URL。",
  "error.provider.activeNotFound": "活动提供商不存在。",
  "error.provider.activeWithoutProviders": "没有提供商时不能设置活动提供商。",

  "error.shortcut.empty": "快捷键不能为空。",
  "error.shortcut.incomplete": "快捷键格式不完整，请不要包含空白键位。",
  "error.shortcut.dupCtrl": "快捷键中重复包含了 Ctrl。",
  "error.shortcut.dupAlt": "快捷键中重复包含了 Alt。",
  "error.shortcut.dupShift": "快捷键中重复包含了 Shift。",
  "error.shortcut.dupWin": "快捷键中重复包含了 Win。",
  "error.shortcut.multipleKeys": "快捷键只能包含一个主键。",
  "error.shortcut.unsupportedKey":
    "不支持的快捷键主键「{key}」，请使用 Space、A–Z、0–9、F1–F12 或常用标点键。",
  "error.shortcut.missingKey": "快捷键必须包含一个主键（如 Space、K、F1）。",
  "error.shortcut.shiftOnly":
    "不能仅使用 Shift 作为修饰键，请配合 {modHint} 组合。",
  "error.shortcut.missingModifier":
    "全局快捷键必须包含至少一个修饰键（{modHint}）。",
  "error.shortcut.reserved": "{shortcut} 是系统保留快捷键，请更换其他组合。",
  "error.shortcut.unsupportedEventKey":
    "不支持这个按键，请按 Space、A–Z、0–9、F1–F12 或常用标点键。",
} as const satisfies Record<string, string>;
