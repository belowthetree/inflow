# inflow-domain 稳定错误码表

> **状态（M8，2026-11-29）：冻结的历史对照表。** 本表由 M8 前的 Python 实现生成，
> 旧 Python 代码已从仓库删除，`tools/` 下的两个生成脚本仅作为历史资料保留，
> 不再能重新扫描生成。**当前权威集合以 `crates/inflow-domain/src/error.rs` 的
> `ErrorCode::ALL` 为准**（`as_str()` 与 serde 由测试保证）；下表「来源」列只用于
> 历史溯源，不表示 Python 仍是运行依赖。
>
> 历史生成方式：`tools/scan_codes.py` 扫描 M8 前 Python 实现中的
> `default_code = "..."` 与 `code="..."` 两种字面量，去重并按 `file:line` 记录首次
> 出现位置；随后叠加 M0 契约的排除清单；最后由 `tools/gen_error_codes.py` 渲染本表。

## 统计

- 扫描命中的去重字面量：**119** 个
- 其中按契约排除的 IPC/运行时传输层专属码：**26** 个
- 契约补入（`default_code`/`code=` 都扫不到但计划 §8 明列）：**1** 个
- 交付的 `ErrorCode` 变体：**94** 个

对照 §9 第 19 条（错误码稳定集合不变）：一旦随版本发布，**只增不减、不改拼写**。

## 排除准则

重写后进程内调用 + `rmcp`（stdio）取代了命名管道/RPC 传输层，因此下列
「传输层专属」码不再有产生者；保留它们只会让调用方写死不可达分支：

- 命名管道：`pipe_*`、`invalid_pipe_name`、`named_pipe_unsupported`
- IPC 帧：`invalid_frame`、`empty_frame`、`frame_too_large`、`invalid_payload`、`invalid_encoding`
- 握手/客户端：`ipc_error`、`unsupported_protocol_version`、`invalid_response`、`method_not_found`
- 单实例与连接文件：`core_already_running`、`core_not_running`、`connection_file_*`、`invalid_connection_file`、`instance_lock_error`

`invalid_json` **保留**：它同时是解析器的错误码（`src/infoworld/parsing/json_parser.py`），
不只是 IPC 帧解码错误。

## 不在本表内的码

`error_code="..."`（任务结果落库列 `jobs.error_code`）不属于
`IwError` 的稳定码集合，故未收编；它们由 `inflow-jobs` 自行约束
（长度上限见 `limits::MAX_ERROR_CODE_LENGTH`）。扫描到的有：

`confirmation_required`, `internal_error`, `invalid_arguments`, `processing_error`, `scope_not_allowed`, `tool_not_found`, `unsupported_job_type`, `write_not_allowed`

## 对照表

| 稳定码 | Rust 变体 | 来源 | 保留 / 排除理由 |
| --- | --- | --- | --- |
| `agent_run_not_found` | `AgentRunNotFound` | `src/infoworld/agent/runs.py:57` | 保留：inflow-agent M5 复用 |
| `agent_session_not_found` | `AgentSessionNotFound` | `src/infoworld/agent/history.py:76` | 保留：inflow-agent M5 复用 |
| `asr_failed` | `AsrFailed` | `src/infoworld/parsing/asr.py:52` | 保留：inflow-parsing M3 复用 |
| `asr_no_text` | `AsrNoText` | `src/infoworld/parsing/asr.py:58` | 保留：inflow-parsing M3 复用 |
| `binary_content` | `BinaryContent` | `src/infoworld/parsing/text.py:33` | 保留：inflow-parsing M3 复用 |
| `connection_file_error` | `ConnectionFileError` | `src/infoworld/ipc/errors.py:58` | 排除：连接文件在重写后消失（进程内调用 + rmcp，无管道/连接文件） |
| `connection_file_remove_failed` | `ConnectionFileRemoveFailed` | `src/infoworld/runtime/connection.py:200` | 排除：连接文件在重写后消失（进程内调用 + rmcp，无管道/连接文件） |
| `connection_file_write_failed` | `ConnectionFileWriteFailed` | `src/infoworld/runtime/connection.py:164` | 排除：连接文件在重写后消失（进程内调用 + rmcp，无管道/连接文件） |
| `core_already_running` | `CoreAlreadyRunning` | `src/infoworld/ipc/errors.py:64` | 排除：单实例锁 / 连接文件在重写后消失（进程内调用 + rmcp，无管道/连接文件） |
| `core_not_running` | `CoreNotRunning` | `src/infoworld/runtime/connection.py:179` | 排除：单实例锁 / 连接文件在重写后消失（进程内调用 + rmcp，无管道/连接文件） |
| `data_directory_error` | `DataDirectoryError` | `src/infoworld/runtime/data_dir.py:170` | 保留：inflow-storage 路径/ACL 复用 |
| `database_closed` | `DatabaseClosed` | `src/infoworld/storage/database.py:865` | 保留：inflow-storage M1 复用 |
| `directory_capture_unsupported` | `DirectoryCaptureUnsupported` | `src/infoworld/services/info_service.py:591` | 保留：inflow-core 用例层（services → inflow-core） 复用 |
| `docx_no_text` | `DocxNoText` | `src/infoworld/parsing/docx_parser.py:86` | 保留：inflow-parsing M3 复用 |
| `duplicate_tool` | `DuplicateTool` | `src/infoworld/agent/registry.py:193` | 保留：inflow-agent M5 复用 |
| `embedding_dimension_mismatch` | `EmbeddingDimensionMismatch` | `src/infoworld/rag/embeddings.py:322` | 保留：inflow-rag M4 复用 |
| `embedding_error` | `EmbeddingError` | `src/infoworld/rag/embeddings.py:65` | 保留：inflow-rag M4 复用 |
| `embedding_provider_error` | `EmbeddingProviderError` | `src/infoworld/rag/embeddings.py:291` | 保留：inflow-rag M4 复用 |
| `embedding_unavailable` | `EmbeddingUnavailable` | `src/infoworld/rag/embeddings.py:270` | 保留：inflow-rag M4 复用 |
| `empty_frame` | `EmptyFrame` | `src/infoworld/ipc/pipe.py:414` | 排除：IPC 帧在重写后消失（进程内调用 + rmcp，无管道/连接文件） |
| `filesystem_error` | `FilesystemError` | `src/infoworld/cli.py:1668` | 保留：inflow-cli M7 复用 |
| `frame_too_large` | `FrameTooLarge` | `src/infoworld/ipc/pipe.py:418` | 排除：IPC 帧在重写后消失（进程内调用 + rmcp，无管道/连接文件） |
| `html_no_text` | `HtmlNoText` | `src/infoworld/parsing/html_parser.py:182` | 保留：inflow-parsing M3 复用 |
| `image_ocr_unavailable` | `ImageOcrUnavailable` | `src/infoworld/parsing/image_parser.py:55` | 保留：inflow-parsing M3 复用 |
| `infoworld_error` | `InfoworldError` | `src/infoworld/domain/errors.py:17` | 保留：inflow-domain / inflow-storage M1 复用 |
| `input_too_large` | `InputTooLarge` | `src/infoworld/parsing/errors.py:48` | 保留：inflow-parsing M3 复用 |
| `instance_lock_error` | `InstanceLockError` | `src/infoworld/runtime/single_instance.py:44` | 排除：单实例锁 / 连接文件在重写后消失（进程内调用 + rmcp，无管道/连接文件） |
| `internal_error` | `InternalError` | `src/infoworld/jobs/worker.py:243` | 保留：inflow-jobs M2 复用 |
| `invalid_connection_file` | `InvalidConnectionFile` | `src/infoworld/runtime/connection.py:65` | 排除：连接文件在重写后消失（进程内调用 + rmcp，无管道/连接文件） |
| `invalid_docx` | `InvalidDocx` | `src/infoworld/parsing/docx_parser.py:55` | 保留：inflow-parsing M3 复用 |
| `invalid_embedding_dimensions` | `InvalidEmbeddingDimensions` | `src/infoworld/rag/embeddings.py:171` | 保留：inflow-rag M4 复用 |
| `invalid_encoding` | `InvalidEncoding` | `src/infoworld/ipc/protocol.py:448` | 排除：IPC 帧在重写后消失（进程内调用 + rmcp，无管道/连接文件） |
| `invalid_frame` | `InvalidFrame` | `src/infoworld/ipc/errors.py:34` | 排除：IPC 帧在重写后消失（进程内调用 + rmcp，无管道/连接文件） |
| `invalid_html` | `InvalidHtml` | `src/infoworld/parsing/html_parser.py:174` | 保留：inflow-parsing M3 复用 |
| `invalid_input` | `InvalidInput` | `src/infoworld/parsing/errors.py:42` | 保留：inflow-parsing M3 复用 |
| `invalid_json` | `InvalidJson` | `src/infoworld/parsing/json_parser.py:42` | 保留：inflow-parsing M3 复用（IPC 帧解码也用它，主要来源是 JSON 解析器） |
| `invalid_office_package` | `InvalidOfficePackage` | `src/infoworld/parsing/archive.py:52` | 保留：inflow-parsing M3 复用 |
| `invalid_params` | `InvalidParams` | `src/infoworld/ipc/protocol.py:504` | 保留：计划 §8 明列的域码；Python 只在位置参数中出现 |
| `invalid_payload` | `InvalidPayload` | `src/infoworld/ipc/protocol.py:455` | 排除：IPC 帧在重写后消失（进程内调用 + rmcp，无管道/连接文件） |
| `invalid_pdf` | `InvalidPdf` | `src/infoworld/parsing/pdf_parser.py:70` | 保留：inflow-parsing M3 复用 |
| `invalid_pipe_name` | `InvalidPipeName` | `src/infoworld/ipc/pipe.py:256` | 排除：命名管道在重写后消失（进程内调用 + rmcp，无管道/连接文件） |
| `invalid_pptx` | `InvalidPptx` | `src/infoworld/parsing/pptx_parser.py:55` | 保留：inflow-parsing M3 复用 |
| `invalid_query` | `InvalidQuery` | `src/infoworld/domain/errors.py:73` | 保留：inflow-domain / inflow-storage M1 复用 |
| `invalid_rag_settings` | `InvalidRagSettings` | `src/infoworld/rag/chat.py:533` | 保留：inflow-rag M4 复用 |
| `invalid_response` | `InvalidResponse` | `src/infoworld/ipc/client.py:128` | 排除：IPC 客户端在重写后消失（进程内调用 + rmcp，无管道/连接文件） |
| `invalid_url` | `InvalidUrl` | `src/infoworld/domain/errors.py:67` | 保留：inflow-domain / inflow-storage M1 复用 |
| `invalid_xlsx` | `InvalidXlsx` | `src/infoworld/parsing/xlsx_parser.py:75` | 保留：inflow-parsing M3 复用 |
| `ipc_error` | `IpcError` | `src/infoworld/ipc/errors.py:16` | 排除：IPC 传输层基类在重写后消失（进程内调用 + rmcp，无管道/连接文件） |
| `item_not_found` | `ItemNotFound` | `src/infoworld/domain/errors.py:79` | 保留：inflow-domain / inflow-storage M1 复用 |
| `job_error` | `JobError` | `src/infoworld/jobs/errors.py:13` | 保留：inflow-jobs M2 复用 |
| `job_not_found` | `JobNotFound` | `src/infoworld/jobs/errors.py:19` | 保留：inflow-jobs M2 复用 |
| `job_state_error` | `JobStateError` | `src/infoworld/jobs/errors.py:30` | 保留：inflow-jobs M2 复用 |
| `json_too_deep` | `JsonTooDeep` | `src/infoworld/parsing/json_parser.py:52` | 保留：inflow-parsing M3 复用 |
| `lease_expired` | `LeaseExpired` | `src/infoworld/jobs/queue.py:42` | 保留：inflow-jobs M2 过期 running 租约回收；M0 清单漏列，additive 补齐 |
| `llm_cancelled` | `LlmCancelled` | `src/infoworld/rag/chat.py:70` | 保留：inflow-rag M4 复用 |
| `llm_error` | `LlmError` | `src/infoworld/rag/chat.py:60` | 保留：inflow-rag M4 复用 |
| `llm_provider_error` | `LlmProviderError` | `src/infoworld/rag/chat.py:225` | 保留：inflow-rag M4 复用 |
| `llm_unavailable` | `LlmUnavailable` | `src/infoworld/agent/service.py:164` | 保留：inflow-agent M5 复用 |
| `memory_action_conflict` | `MemoryActionConflict` | `src/infoworld/domain/errors.py:182` | 保留：inflow-domain / inflow-storage M1 复用 |
| `memory_cloud_denied` | `MemoryCloudDenied` | `src/infoworld/memory/service.py:138` | 保留：inflow-memory M6 复用 |
| `memory_confirmation_required` | `MemoryConfirmationRequired` | `src/infoworld/domain/errors.py:164` | 保留：inflow-domain / inflow-storage M1 复用 |
| `memory_cursor_expired` | `MemoryCursorExpired` | `src/infoworld/domain/errors.py:140` | 保留：inflow-domain / inflow-storage M1 复用 |
| `memory_disabled` | `MemoryDisabled` | `src/infoworld/domain/errors.py:170` | 保留：inflow-domain / inflow-storage M1 复用 |
| `memory_error` | `MemoryError` | `src/infoworld/domain/errors.py:108` | 保留：inflow-domain / inflow-storage M1 复用 |
| `memory_invalid_query` | `MemoryInvalidQuery` | `src/infoworld/memory/composition.py:410` | 保留：inflow-memory M6 复用 |
| `memory_invalid_ref` | `MemoryInvalidRef` | `src/infoworld/domain/errors.py:134` | 保留：inflow-domain / inflow-storage M1 复用 |
| `memory_not_found` | `MemoryNotFound` | `src/infoworld/domain/errors.py:114` | 保留：inflow-domain / inflow-storage M1 复用 |
| `memory_revision_conflict` | `MemoryRevisionConflict` | `src/infoworld/domain/errors.py:152` | 保留：inflow-domain / inflow-storage M1 复用 |
| `memory_scope_changed` | `MemoryScopeChanged` | `src/infoworld/domain/errors.py:146` | 保留：inflow-domain / inflow-storage M1 复用 |
| `memory_snapshot_not_found` | `MemorySnapshotNotFound` | `src/infoworld/domain/errors.py:128` | 保留：inflow-domain / inflow-storage M1 复用 |
| `memory_source_changed` | `MemorySourceChanged` | `src/infoworld/domain/errors.py:158` | 保留：inflow-domain / inflow-storage M1 复用 |
| `memory_suppressed` | `MemorySuppressed` | `src/infoworld/domain/errors.py:176` | 保留：inflow-domain / inflow-storage M1 复用 |
| `memory_suppression_key_missing` | `MemorySuppressionKeyMissing` | `src/infoworld/domain/errors.py:188` | 保留：inflow-domain / inflow-storage M1 复用 |
| `method_not_found` | `MethodNotFound` | `src/infoworld/ipc/application.py:519` | 排除：JSON-RPC 分派（rmcp 接管）在重写后消失（进程内调用 + rmcp，无管道/连接文件） |
| `model_http_error` | `ModelHttpError` | `src/infoworld/rag/http.py:44` | 保留：inflow-rag M4 复用 |
| `named_pipe_unsupported` | `NamedPipeUnsupported` | `src/infoworld/ipc/pipe.py:97` | 排除：命名管道在重写后消失（进程内调用 + rmcp，无管道/连接文件） |
| `object_store_error` | `ObjectStoreError` | `src/infoworld/domain/errors.py:206` | 保留：inflow-domain / inflow-storage M1 复用 |
| `ocr_failed` | `OcrFailed` | `src/infoworld/parsing/ocr.py:49` | 保留：inflow-parsing M3 复用 |
| `ocr_no_text` | `OcrNoText` | `src/infoworld/parsing/ocr.py:55` | 保留：inflow-parsing M3 复用 |
| `ocr_unavailable` | `OcrUnavailable` | `src/infoworld/parsing/ocr.py:43` | 保留：inflow-parsing M3 复用 |
| `office_archive_too_complex` | `OfficeArchiveTooComplex` | `src/infoworld/parsing/archive.py:34` | 保留：inflow-parsing M3 复用 |
| `office_archive_too_large` | `OfficeArchiveTooLarge` | `src/infoworld/parsing/archive.py:43` | 保留：inflow-parsing M3 复用 |
| `parse_failed` | `ParseFailed` | `src/infoworld/parsing/errors.py:20` | 保留：inflow-parsing M3 复用 |
| `parser_contract_error` | `ParserContractError` | `src/infoworld/parsing/contracts.py:29` | 保留：inflow-parsing M3 复用 |
| `parser_dependency_missing` | `ParserDependencyMissing` | `src/infoworld/parsing/errors.py:77` | 保留：inflow-parsing M3 复用 |
| `parser_registration_error` | `ParserRegistrationError` | `src/infoworld/parsing/errors.py:84` | 保留：inflow-parsing M3 复用 |
| `pdf_encrypted` | `PdfEncrypted` | `src/infoworld/parsing/pdf_parser.py:62` | 保留：inflow-parsing M3 复用 |
| `pdf_no_text` | `PdfNoText` | `src/infoworld/parsing/pdf_parser.py:145` | 保留：inflow-parsing M3 复用 |
| `pdf_render_failed` | `PdfRenderFailed` | `src/infoworld/parsing/pdf_render.py:94` | 保留：inflow-parsing M3 复用 |
| `pdf_renderer_unavailable` | `PdfRendererUnavailable` | `src/infoworld/parsing/pdf_render.py:38` | 保留：inflow-parsing M3 复用 |
| `pipe_access_denied` | `PipeAccessDenied` | `src/infoworld/ipc/pipe.py:230` | 排除：命名管道在重写后消失（进程内调用 + rmcp，无管道/连接文件） |
| `pipe_closed` | `PipeClosed` | `src/infoworld/ipc/errors.py:46` | 排除：命名管道在重写后消失（进程内调用 + rmcp，无管道/连接文件） |
| `pipe_create_failed` | `PipeCreateFailed` | `src/infoworld/ipc/pipe.py:278` | 排除：命名管道在重写后消失（进程内调用 + rmcp，无管道/连接文件） |
| `pipe_event_failed` | `PipeEventFailed` | `src/infoworld/ipc/pipe.py:211` | 排除：命名管道在重写后消失（进程内调用 + rmcp，无管道/连接文件） |
| `pipe_io_error` | `PipeIoError` | `src/infoworld/ipc/pipe.py:234` | 排除：命名管道在重写后消失（进程内调用 + rmcp，无管道/连接文件） |
| `pipe_stopped` | `PipeStopped` | `src/infoworld/ipc/pipe.py:552` | 排除：命名管道在重写后消失（进程内调用 + rmcp，无管道/连接文件） |
| `pipe_timeout` | `PipeTimeout` | `src/infoworld/ipc/errors.py:52` | 排除：命名管道在重写后消失（进程内调用 + rmcp，无管道/连接文件） |
| `pipe_unavailable` | `PipeUnavailable` | `src/infoworld/ipc/errors.py:40` | 排除：命名管道在重写后消失（进程内调用 + rmcp，无管道/连接文件） |
| `pptx_no_text` | `PptxNoText` | `src/infoworld/parsing/pptx_parser.py:109` | 保留：inflow-parsing M3 复用 |
| `revision_conflict` | `RevisionConflict` | `src/infoworld/services/info_service.py:833` | 保留：inflow-core 用例层（services → inflow-core） 复用 |
| `runtime_acl_error` | `RuntimeAclError` | `src/infoworld/runtime/acl.py:185` | 保留：inflow-storage 路径/ACL 复用 |
| `schema_error` | `SchemaError` | `src/infoworld/domain/errors.py:200` | 保留：inflow-domain / inflow-storage M1 复用 |
| `secret_not_supported` | `SecretNotSupported` | `src/infoworld/mcp_server.py:449` | 保留：inflow-cli MCP M7 复用 |
| `secret_store_error` | `SecretStoreError` | `src/infoworld/storage/secrets.py:63` | 保留：inflow-storage M1 复用 |
| `security_violation` | `SecurityViolation` | `src/infoworld/domain/errors.py:96` | 保留：inflow-domain / inflow-storage M1 复用 |
| `service_closed` | `ServiceClosed` | `src/infoworld/domain/errors.py:102` | 保留：inflow-domain / inflow-storage M1 复用 |
| `storage_error` | `StorageError` | `src/infoworld/domain/errors.py:194` | 保留：inflow-domain / inflow-storage M1 复用 |
| `storage_update_forbidden` | `StorageUpdateForbidden` | `src/infoworld/api/application.py:808` | 保留：inflow-core M1.5+ 复用 |
| `subscription_auth_error` | `SubscriptionAuthError` | `docs/subscription-design.md` | 新增：订阅鉴权失效 |
| `subscription_not_found` | `SubscriptionNotFound` | `docs/subscription-design.md` | 新增：订阅不存在 |
| `subscription_sync_error` | `SubscriptionSyncError` | `docs/subscription-design.md` | 新增：订阅同步/解析异常 |
| `text_encoding_error` | `TextEncodingError` | `src/infoworld/parsing/text.py:40` | 保留：inflow-parsing M3 复用 |
| `text_too_large` | `TextTooLarge` | `src/infoworld/parsing/errors.py:54` | 保留：inflow-parsing M3 复用 |
| `tool_error` | `ToolError` | `src/infoworld/agent/service.py:568` | 保留：inflow-agent M5 复用 |
| `transcription_unavailable` | `TranscriptionUnavailable` | `src/infoworld/parsing/asr.py:46` | 保留：inflow-parsing M3 复用 |
| `unsupported_encoding` | `UnsupportedEncoding` | `src/infoworld/parsing/text.py:26` | 保留：inflow-parsing M3 复用 |
| `unsupported_format` | `UnsupportedFormat` | `src/infoworld/parsing/errors.py:36` | 保留：inflow-parsing M3 复用 |
| `unsupported_operation` | `UnsupportedOperation` | `src/infoworld/domain/errors.py:90` | 保留：inflow-domain / inflow-storage M1 复用 |
| `unsupported_protocol_version` | `UnsupportedProtocolVersion` | `src/infoworld/ipc/client.py:51` | 排除：IPC 握手在重写后消失（进程内调用 + rmcp，无管道/连接文件） |
| `validation_error` | `ValidationError` | `src/infoworld/domain/errors.py:47` | 保留：inflow-domain / inflow-storage M1 复用 |
| `vector_index_generation_changed` | `VectorIndexGenerationChanged` | `src/infoworld/storage/vectors.py:429` | 保留：inflow-storage M1 复用 |
| `vector_index_too_large` | `VectorIndexTooLarge` | `src/infoworld/storage/vectors.py:380` | 保留：inflow-storage M1 复用 |
| `vector_index_unavailable` | `VectorIndexUnavailable` | `src/infoworld/storage/vectors.py:486` | 保留：inflow-storage M1 复用 |
| `xlsx_no_text` | `XlsxNoText` | `src/infoworld/parsing/xlsx_parser.py:91` | 保留：inflow-parsing M3 复用 |
