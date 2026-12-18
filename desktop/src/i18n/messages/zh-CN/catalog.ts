/**
 * 核心固定 ID 目录、条目来源占位符、内置规范分类与确定性关键词标签的简体中文词典。
 *
 * 与 `crates/inflow-core` / `crates/inflow-pipeline` / `crates/inflow-rag` /
 * `crates/inflow-parsing` 的原始中文回退文案保持逐字一致，避免破坏既有测试与夹具。
 */
export const zhCatalog = {
  // ---- Pipeline stages & options (5 stages, 17 options) ----
  "catalog.stage.unnamed": "未命名工序",

  "catalog.stage.semantic_classification.name": "Agent 语义分类",
  "catalog.stage.semantic_classification.description":
    "阅读当前信息，产出一个分类和一组关键词标签。",
  "catalog.stage.semantic_classification.option.max_tags.label": "标签数量上限",
  "catalog.stage.semantic_classification.option.max_tags.description":
    "单次 Agent 分类最多保留的标签数。",
  "catalog.stage.semantic_classification.option.allow_cloud.label":
    "允许云端模型",
  "catalog.stage.semantic_classification.option.allow_cloud.description":
    "默认允许云端模型，但条目本身仍须允许云端处理；secret 内容永不发送。",

  "catalog.stage.relation_build.name": "动态关联",
  "catalog.stage.relation_build.description":
    "按共享分类与关键词标签重建当前信息的关联和证据。",
  "catalog.stage.relation_build.option.min_score.label": "最低关联分数",
  "catalog.stage.relation_build.option.min_score.description":
    "相同分类计 0.4，每个共享标签增加 0.3。",
  "catalog.stage.relation_build.option.max_candidates.label": "候选数量上限",
  "catalog.stage.relation_build.option.max_candidates.description":
    "每次重建最多保留的高分关联数量。",
  "catalog.stage.relation_build.option.semantic_candidates.label":
    "语义候选数量上限",
  "catalog.stage.relation_build.option.semantic_candidates.description":
    "每次重建最多并入多少个已存向量下的语义近邻；0 表示不查语义近邻。",
  "catalog.stage.relation_build.option.semantic_min_similarity.label":
    "语义最低相似度",
  "catalog.stage.relation_build.option.semantic_min_similarity.description":
    "语义近邻的最低余弦相似度；低于它的近邻不会并入候选。",
  "catalog.stage.relation_build.option.semantic_weight.label": "语义权重",
  "catalog.stage.relation_build.option.semantic_weight.description":
    "0 表示关闭语义通道；开启后语义相似度只加分不减分，标签已有的分数不会被压低。",

  "catalog.stage.narrative_update.name": "叙事更新",
  "catalog.stage.narrative_update.description":
    "列举关联信息的多个可能用途，并更新多对多叙事索引。",
  "catalog.stage.narrative_update.option.max_narratives.label": "叙事数量上限",
  "catalog.stage.narrative_update.option.max_narratives.description":
    "一个关联组件单次最多更新的叙事数量。",
  "catalog.stage.narrative_update.option.max_items.label": "叙事信息上限",
  "catalog.stage.narrative_update.option.max_items.description":
    "发送给模型和单个叙事允许引用的最大信息数。",
  "catalog.stage.narrative_update.option.max_purpose_chars.label":
    "叙事用途字数上限",
  "catalog.stage.narrative_update.option.max_purpose_chars.description":
    "单条叙事用途（purpose）允许的最大字符数，同时用于提示词、工具约束和结果校验。",
  "catalog.stage.narrative_update.option.allow_cloud.label": "允许云端模型",
  "catalog.stage.narrative_update.option.allow_cloud.description":
    "默认允许云端模型；目标与每条参考信息仍须独立允许云端处理，secret 内容永不发送。",

  "catalog.stage.semantic_index.name": "语义实体索引",
  "catalog.stage.semantic_index.description":
    "把当前信息的分类、标签和叙事写成向量，供按实体语义检索。",
  "catalog.stage.semantic_index.option.index_categories.label": "索引分类",
  "catalog.stage.semantic_index.option.index_categories.description":
    "为当前信息的分类标签建立向量。",
  "catalog.stage.semantic_index.option.index_tags.label": "索引标签",
  "catalog.stage.semantic_index.option.index_tags.description":
    "为当前信息的每个标签建立向量。",
  "catalog.stage.semantic_index.option.index_narratives.label": "索引叙事",
  "catalog.stage.semantic_index.option.index_narratives.description":
    "为当前信息所属叙事的标题与摘要建立向量。",
  "catalog.stage.semantic_index.option.max_narratives.label": "叙事数量上限",
  "catalog.stage.semantic_index.option.max_narratives.description":
    "单次最多为多少个所属叙事建立向量。",
  "catalog.stage.semantic_index.option.allow_cloud.label": "允许云端向量模型",
  "catalog.stage.semantic_index.option.allow_cloud.description":
    "默认允许云端模型，但条目本身仍须允许云端处理；local_only 条目不会发送给远端 embedding。",

  "catalog.stage.folder_synthesis.name": "文件夹语义解读",
  "catalog.stage.folder_synthesis.description":
    "阅读文件夹结构统计与关键文件摘录，产出目录概览、子目录职责与推荐关注文件。",
  "catalog.stage.folder_synthesis.option.allow_cloud.label": "允许云端模型",
  "catalog.stage.folder_synthesis.option.allow_cloud.description":
    "默认允许云端模型，但文件夹条目仍须允许云端处理；本机绝对路径与敏感文件永不发送。",

  // ---- Built-in embedding models (3) ----
  "catalog.embedding.badge.recommended": "推荐",
  "catalog.embedding.badge.lightweight": "轻量英文",

  "catalog.embedding.bge-small-zh-v1.5.name": "BGE Small 中文",
  "catalog.embedding.bge-small-zh-v1.5.description":
    "体积最小、速度最快的中文模型，适合作为默认选择。",
  "catalog.embedding.bge-small-zh-v1.5.languages": "中文",

  "catalog.embedding.bge-m3.name": "BGE-M3 多语",
  "catalog.embedding.bge-m3.description":
    "质量最好、支持 8192 上下文的多语模型；下载与内存占用较大。",
  "catalog.embedding.bge-m3.languages": "中文 / 英文 / 多语",

  "catalog.embedding.all-MiniLM-L6-v2.name": "MiniLM 英文",
  "catalog.embedding.all-MiniLM-L6-v2.description":
    "最小的英文模型，速度快；中文内容不建议使用。",
  "catalog.embedding.all-MiniLM-L6-v2.languages": "英文",

  // ---- Built-in Whisper profiles (7) ----
  "catalog.whisper.tiny.label": "tiny（75 MiB，兜底，中文质量差）",
  "catalog.whisper.base.label": "base（142 MiB，勉强可用）",
  "catalog.whisper.small.label": "small（466 MiB，中文可用起点）",
  "catalog.whisper.medium.label": "medium（1.5 GiB，质量优先）",
  "catalog.whisper.large-v3.label": "large-v3（2.9 GiB，最高质量）",
  "catalog.whisper.large-v3-turbo.label": "large-v3-turbo（1.5 GiB，速度优先）",
  "catalog.whisper.large-v3-turbo-q5_0.label":
    "large-v3-turbo-q5_0（547 MiB，推荐折中）",

  // ---- ItemSource label_kind placeholders (9) ----
  "catalog.source.unknown": "未知来源",
  "catalog.source.file": "本地文件",
  "catalog.source.folder": "本地文件夹",
  "catalog.source.url": "网页链接",
  "catalog.source.manual": "手动输入",
  "catalog.source.selection_popup": "划词添加",
  "catalog.source.browser_extension": "浏览器扩展",
  "catalog.source.os_context_menu": "系统右键菜单",
  "catalog.source.macos_service": "系统服务",
  "catalog.source.subscription_feed": "RSS 订阅",
  "catalog.source.subscription_email": "邮件订阅",
  "catalog.source.subscription_webpage": "网页监控",
  "catalog.source.subscription_digest": "订阅简报",

  // ---- Canonical built-in categories (10) ----
  "catalog.category.note": "笔记",
  "catalog.category.document": "文档",
  "catalog.category.webpage": "网页",
  "catalog.category.email": "邮件",
  "catalog.category.image": "图片",
  "catalog.category.media": "音视频",
  "catalog.category.file": "文件",
  "catalog.category.folder": "文件夹",
  "catalog.category.model3d": "3D 模型",
  "catalog.category.other": "其他",

  // ---- Canonical deterministic keyword tags (13) ----
  "catalog.tag.meeting": "会议",
  "catalog.tag.report": "报告",
  "catalog.tag.contract": "合同",
  "catalog.tag.invoice": "发票",
  "catalog.tag.resume": "简历",
  "catalog.tag.proposal": "方案",
  "catalog.tag.budget": "预算",
  "catalog.tag.requirement": "需求",
  "catalog.tag.design": "设计",
  "catalog.tag.summary": "总结",
  "catalog.tag.tutorial": "教程",
  "catalog.tag.paper": "论文",
  "catalog.tag.code": "代码",
} as const satisfies Record<string, string>;
