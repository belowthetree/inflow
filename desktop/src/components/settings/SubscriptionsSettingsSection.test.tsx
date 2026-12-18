import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { DesktopBridgeError } from "../../bridge/DesktopBridge";
import { MockDesktopBridge } from "../../bridge/MockDesktopBridge";
import { createBridgeStub } from "../../test/bridgeStub";
import { SubscriptionsSettingsSection } from "./SubscriptionsSettingsSection";

describe("SubscriptionsSettingsSection", () => {
  it("supports discovery, test connection, private=>local_only lock, sync, pause, delete, and OPML", async () => {
    const user = userEvent.setup();
    const mockBridge = new MockDesktopBridge({ seed: false, latencyMs: 0 });
    const onRefresh = vi.fn();
    const onLibraryMutated = vi.fn();

    render(
      <SubscriptionsSettingsSection
        active
        bridge={mockBridge}
        onRefresh={onRefresh}
        onLibraryMutated={onLibraryMutated}
        onClose={vi.fn()}
      />,
    );

    expect(await screen.findByTestId("sub-runtime-badge")).toHaveTextContent(
      "调度器运行中",
    );

    // Open create form -> test discover & default normal+cloud_allowed -> test private=>local_only lock
    await user.click(screen.getByTestId("sub-add-btn"));
    await user.type(
      screen.getByTestId("sub-form-url"),
      "https://engineering.example.com",
    );
    await user.click(screen.getByTestId("sub-discover-btn"));

    await waitFor(() => {
      expect(screen.getByTestId("sub-form-url")).toHaveValue(
        "https://engineering.example.com/feed.xml",
      );
      expect(screen.getByTestId("sub-form-name")).toHaveValue(
        "engineering.example.com Updates",
      );
    });

    expect(screen.getByTestId("sub-form-security")).toHaveValue("normal");
    expect(screen.getByTestId("sub-form-cloud")).toHaveValue("cloud_allowed");
    expect(screen.getByTestId("sub-form-cloud")).not.toBeDisabled();

    // Switching to private locks cloudPolicy to local_only
    await user.selectOptions(screen.getByTestId("sub-form-security"), "private");
    expect(screen.getByTestId("sub-form-cloud")).toHaveValue("local_only");
    expect(screen.getByTestId("sub-form-cloud")).toBeDisabled();
    expect(screen.getByTestId("sub-private-lock-hint")).toBeInTheDocument();

    // Switch back to default normal + cloud_allowed, probe connection, then save
    await user.selectOptions(screen.getByTestId("sub-form-security"), "normal");
    await user.selectOptions(screen.getByTestId("sub-form-cloud"), "cloud_allowed");
    await user.click(screen.getByTestId("sub-test-conn-btn"));
    expect(await screen.findByTestId("sub-test-result")).toHaveTextContent(
      "连接成功",
    );

    await user.click(screen.getByTestId("sub-form-follow-updates"));
    await user.click(screen.getByTestId("sub-form-save"));
    expect(await screen.findByTestId("sub-notice")).toHaveTextContent("已创建订阅");

    const subs = await mockBridge.listSubscriptions();
    expect(subs).toHaveLength(1);
    const createdId = subs[0].id;
    expect(subs[0].securityLevel).toBe("normal");
    expect(subs[0].cloudPolicy).toBe("cloud_allowed");
    expect(subs[0].config?.followItemUpdates).toBe(true);

    // Sync now -> increases ingestedCount & refreshes library
    await user.click(await screen.findByTestId(`sub-sync-${createdId}`));
    await waitFor(() => {
      expect(screen.getByTestId("sub-notice")).toHaveTextContent("新增收入 1 条");
      expect(onRefresh).toHaveBeenCalled();
      expect(onLibraryMutated).toHaveBeenCalledTimes(1);
    });

    // View run history
    await user.click(screen.getByTestId(`sub-runs-${createdId}`));
    expect(
      await screen.findByTestId(`sub-runs-list-${createdId}`),
    ).toHaveTextContent("抓取 1");

    // Pause subscription
    await user.click(screen.getByTestId(`sub-toggle-${createdId}`));
    expect(
      await screen.findByTestId(`sub-status-${createdId}`),
    ).toHaveTextContent("已暂停");

    // Export OPML -> shows valid XML
    await user.click(screen.getByTestId("sub-export-opml-btn"));
    const exportArea = (await screen.findByTestId(
      "sub-opml-export-xml",
    )) as HTMLTextAreaElement;
    expect(exportArea.value).toContain(
      "https://engineering.example.com/feed.xml",
    );

    // Import OPML -> skips duplicate + creates new one
    await user.click(screen.getByTestId("sub-import-opml-btn"));
    await user.type(
      screen.getByTestId("sub-opml-textarea"),
      `<opml version="2.0"><body><outline text="Dup" xmlUrl="https://engineering.example.com/feed.xml"/><outline text="Second" xmlUrl="https://second.example.com/atom.xml"/></body></opml>`,
    );
    await user.click(screen.getByTestId("sub-opml-import-submit"));
    await waitFor(() => {
      expect(screen.getByTestId("sub-notice")).toHaveTextContent(
        "新增 1 个，跳过重复 1 个",
      );
    });

    // Delete first subscription with deleteIngestedItems checked
    await user.click(screen.getByTestId(`sub-delete-${createdId}`));
    await user.click(
      screen.getByTestId(`sub-delete-items-checkbox-${createdId}`),
    );
    await user.click(screen.getByTestId(`sub-delete-confirm-btn-${createdId}`));
    await waitFor(() => {
      expect(screen.getByTestId("sub-notice")).toHaveTextContent(
        "同步软删除独占条目 1 条",
      );
      expect(onLibraryMutated).toHaveBeenCalledTimes(2);
    });
  });

  it("displays power-paused telemetry banner accurately from bridge", async () => {
    const bridge = createBridgeStub({
      getSubscriptionRuntimeStatus: vi.fn().mockResolvedValue({
        running: true,
        enabled: true,
        pausedByPower: true,
        powerPauseReason: "energy_saver",
        activeSyncs: 0,
        totalSubscriptions: 2,
        enabledSubscriptions: 1,
      }),
    });

    render(
      <SubscriptionsSettingsSection
        active
        bridge={bridge}
        onRefresh={vi.fn()}
        onClose={vi.fn()}
      />,
    );

    expect(await screen.findByTestId("sub-runtime-badge")).toHaveTextContent(
      "系统省电模式",
    );
  });

  it("supports Email (IMAP) tab presets, write-only credentials, mailbox selection, privacy lock, and sync", async () => {
    const user = userEvent.setup();
    const mockBridge = new MockDesktopBridge({ seed: false, latencyMs: 0 });
    const onRefresh = vi.fn();
    const onLibraryMutated = vi.fn();

    render(
      <SubscriptionsSettingsSection
        active
        bridge={mockBridge}
        onRefresh={onRefresh}
        onLibraryMutated={onLibraryMutated}
        onClose={vi.fn()}
      />,
    );

    await screen.findByTestId("sub-runtime-badge");
    await user.click(screen.getByTestId("sub-add-btn"));
    await user.click(screen.getByTestId("sub-tab-email"));

    expect(screen.getByTestId("sub-email-preset")).toHaveValue("qq");
    expect(screen.getByTestId("sub-email-guide")).toHaveTextContent("QQ 邮箱");
    expect(screen.getByTestId("sub-email-host")).toHaveValue("imap.qq.com");

    // Switching to 163 preset updates host and enables IMAP ID
    await user.selectOptions(screen.getByTestId("sub-email-preset"), "163");
    expect(screen.getByTestId("sub-email-host")).toHaveValue("imap.163.com");
    expect(screen.getByTestId("sub-email-send-id")).toBeChecked();

    const appSecret = "super-secret-imap-auth-code";
    await user.type(screen.getByTestId("sub-form-name"), "My 163 Digest");
    await user.type(
      screen.getByTestId("sub-email-username"),
      "reader@163.com",
    );
    await user.type(screen.getByTestId("sub-email-password"), appSecret);

    // Probe IMAP connection & select discovered Newsletters folder
    await user.click(screen.getByTestId("sub-test-conn-btn"));
    expect(await screen.findByTestId("sub-test-result")).toHaveTextContent(
      "发现 3 个文件夹",
    );
    const newslettersBox = await screen.findByTestId(
      "sub-email-mailbox-Newsletters",
    );
    await user.click(newslettersBox);
    expect(screen.getByTestId("sub-email-mailboxes")).toHaveValue(
      "INBOX, Newsletters",
    );

    // Default policy is normal + cloud_allowed; verify private lock also holds
    expect(screen.getByTestId("sub-form-security")).toHaveValue("normal");
    expect(screen.getByTestId("sub-form-cloud")).toHaveValue("cloud_allowed");
    await user.selectOptions(screen.getByTestId("sub-form-security"), "private");
    expect(screen.getByTestId("sub-form-cloud")).toHaveValue("local_only");
    expect(screen.getByTestId("sub-form-cloud")).toBeDisabled();
    await user.selectOptions(screen.getByTestId("sub-form-security"), "normal");
    await user.selectOptions(
      screen.getByTestId("sub-form-cloud"),
      "cloud_allowed",
    );

    await user.click(screen.getByTestId("sub-form-save"));
    expect(await screen.findByTestId("sub-notice")).toHaveTextContent(
      "已创建订阅",
    );

    // Write-only secret must never be echoed in the rendered subscription list
    expect(screen.getByTestId("sub-list")).not.toHaveTextContent(appSecret);

    const subs = await mockBridge.listSubscriptions();
    expect(subs).toHaveLength(1);
    const emailSub = subs[0];
    expect(emailSub.kind).toBe("email_imap");
    expect(emailSub.securityLevel).toBe("normal");
    expect(emailSub.cloudPolicy).toBe("cloud_allowed");
    expect(emailSub.credentialConfigured).toBe(true);
    expect(emailSub.emailConfig?.host).toBe("imap.163.com");
    expect(emailSub.emailConfig?.sendImapId).toBe(true);
    expect(emailSub.emailConfig?.mailboxes).toEqual(["INBOX", "Newsletters"]);

    // Manual sync ingests an email item cleanly
    await user.click(await screen.findByTestId(`sub-sync-${emailSub.id}`));
    await waitFor(() => {
      expect(screen.getByTestId("sub-notice")).toHaveTextContent(
        "新增收入 1 条",
      );
      expect(onLibraryMutated).toHaveBeenCalledTimes(1);
    });
  });

  it("supports creating, running (opening latest & run history), pausing, and deleting AI subscription digests", async () => {
    const user = userEvent.setup();
    const mockBridge = new MockDesktopBridge({ seed: false, latencyMs: 0 });
    const sub = await mockBridge.createSubscription({
      kind: "rss_atom",
      name: "Rust Release Blog",
      config: {
        url: "https://blog.rust-lang.org/feed.xml",
        contentMode: "feed_content",
        allowPrivateNetwork: false,
        filters: {
          includeKeywords: [],
          excludeKeywords: [],
          allowedSenders: [],
          blockedSenders: [],
          requireListUnsubscribe: false,
        },
        initialMaxItems: 20,
        followItemUpdates: false,
      },
      defaultCategory: "技术",
      defaultTags: ["rust"],
      syncImmediately: true,
    });

    const onRefresh = vi.fn();
    const onLibraryMutated = vi.fn();
    const onOpenItem = vi.fn();

    render(
      <SubscriptionsSettingsSection
        active
        bridge={mockBridge}
        onRefresh={onRefresh}
        onLibraryMutated={onLibraryMutated}
        onOpenItem={onOpenItem}
        onClose={vi.fn()}
      />,
    );

    await screen.findByTestId("digest-section");
    await user.click(screen.getByTestId("digest-new-btn"));

    // Selecting private security forces cloud_policy = local_only and disables dropdown
    await user.selectOptions(
      screen.getByTestId("digest-security-select"),
      "private",
    );
    expect(screen.getByTestId("digest-cloud-select")).toHaveValue("local_only");
    expect(screen.getByTestId("digest-cloud-select")).toBeDisabled();
    await user.selectOptions(
      screen.getByTestId("digest-security-select"),
      "normal",
    );

    await user.type(screen.getByTestId("digest-name-input"), "Rust Weekly");
    await user.selectOptions(
      screen.getByTestId("digest-scope-select"),
      "subscriptions",
    );
    await user.click(screen.getByTestId(`digest-scope-sub-${sub.id}`));
    await user.selectOptions(
      screen.getByTestId("digest-cadence-select"),
      "weekly",
    );
    await user.selectOptions(screen.getByTestId("digest-weekday-select"), "5");
    await user.type(screen.getByTestId("digest-prompt-input"), "Focus on std");
    await user.click(screen.getByTestId("digest-form-save"));

    expect(await screen.findByTestId("sub-notice")).toHaveTextContent(
      "已创建订阅简报计划",
    );
    const digests = await mockBridge.listSubscriptionDigests();
    expect(digests).toHaveLength(1);
    const digest = digests[0];
    expect(digest.scopeSubscriptionIds).toEqual([sub.id]);
    expect(digest.cadence).toBe("weekly");
    expect(digest.scheduleWeekday).toBe(5);

    // Run digest immediately and verify library mutation + clickable latest digest
    await user.click(await screen.findByTestId(`digest-run-${digest.id}`));
    await waitFor(() => {
      expect(screen.getByTestId("sub-notice")).toHaveTextContent(
        "已生成简报",
      );
      expect(onLibraryMutated).toHaveBeenCalledTimes(1);
    });
    const openLatestBtn = await screen.findByTestId(
      `digest-open-latest-${digest.id}`,
    );
    await user.click(openLatestBtn);
    expect(onOpenItem).toHaveBeenCalledTimes(1);
    const generatedItemId = onOpenItem.mock.calls[0]?.[0] as string;
    const loadedItem = await mockBridge.getItem(generatedItemId);
    expect(loadedItem).not.toBeNull();
    expect(loadedItem?.digestMeta?.digestId).toBe(digest.id);
    expect(loadedItem?.digestMeta?.citations).toHaveLength(1);

    // Inspect run history drawer & open item from run row
    await user.click(screen.getByTestId(`digest-runs-${digest.id}`));
    const runsBox = await screen.findByTestId(`digest-runs-list-${digest.id}`);
    expect(runsBox).toHaveTextContent("成功");
    expect(runsBox).toHaveTextContent("来源 1 / 引用 1");

    // Pause then delete including generated digest items (leaving source article intact)
    await user.click(screen.getByTestId(`digest-toggle-${digest.id}`));
    expect(await screen.findByTestId(`digest-status-${digest.id}`)).toHaveTextContent(
      "已暂停",
    );

    await user.click(screen.getByTestId(`digest-delete-${digest.id}`));
    await user.click(
      await screen.findByTestId(`digest-delete-items-checkbox-${digest.id}`),
    );
    await user.click(screen.getByTestId(`digest-delete-confirm-btn-${digest.id}`));

    await waitFor(() => {
      expect(screen.getByTestId("sub-notice")).toHaveTextContent(
        "同时清理 1 篇简报条目",
      );
    });
    expect(await mockBridge.listSubscriptionDigests()).toHaveLength(0);
    // Original subscribed article must remain untouched
    const listAfter = await mockBridge.searchItems({});
    expect(listAfter.items.some((it) => it.title.includes("Rust Release Blog"))).toBe(
      true,
    );
  });

  it("preserves created schedule when runImmediately fails and lets user retry without duplicating", async () => {
    const user = userEvent.setup();
    const mockBridge = new MockDesktopBridge({ seed: false, latencyMs: 0 });
    await mockBridge.createSubscription({
      kind: "rss_atom",
      name: "Retry Source Feed",
      config: {
        url: "https://example.org/feed.xml",
        contentMode: "feed_content",
        allowPrivateNetwork: false,
        filters: {
          includeKeywords: [],
          excludeKeywords: [],
          allowedSenders: [],
          blockedSenders: [],
          requireListUnsubscribe: false,
        },
        initialMaxItems: 20,
        followItemUpdates: false,
      },
      defaultTags: [],
      syncImmediately: true,
    });

    const origRun = mockBridge.runSubscriptionDigestNow.bind(mockBridge);
    vi.spyOn(mockBridge, "runSubscriptionDigestNow")
      .mockRejectedValueOnce(
        new DesktopBridgeError("远端大模型超时", "internal_error"),
      )
      .mockImplementation((input) => origRun(input));

    render(
      <SubscriptionsSettingsSection
        active
        bridge={mockBridge}
        onRefresh={vi.fn()}
        onClose={vi.fn()}
      />,
    );

    await screen.findByTestId("digest-section");
    await user.click(screen.getByTestId("digest-new-btn"));
    await user.type(screen.getByTestId("digest-name-input"), "Retryable Brief");
    await user.click(screen.getByTestId("digest-run-immediately-checkbox"));
    await user.click(screen.getByTestId("digest-form-save"));

    await waitFor(() => {
      expect(screen.queryByTestId("digest-form")).not.toBeInTheDocument();
      expect(screen.getByTestId("digest-list")).toHaveTextContent(
        "Retryable Brief",
      );
      expect(screen.getByTestId("sub-notice")).toHaveTextContent(
        "已创建订阅简报计划",
      );
      expect(screen.getByTestId("sub-error")).toHaveTextContent(
        "首次立即生成失败",
      );
    });

    const created = (await mockBridge.listSubscriptionDigests())[0];
    await user.click(await screen.findByTestId(`digest-run-${created.id}`));
    await waitFor(() => {
      expect(screen.getByTestId("sub-notice")).toHaveTextContent("已生成简报");
    });
    expect(await mockBridge.listSubscriptionDigests()).toHaveLength(1);
  });

  it("tracks concurrent digest runs per digest ID without premature button re-enable", async () => {
    const user = userEvent.setup();
    const mockBridge = new MockDesktopBridge({ seed: false, latencyMs: 0 });
    const digestA = await mockBridge.createSubscriptionDigest({
      name: "Digest Alpha",
      scopeKind: "all",
      scopeSubscriptionIds: [],
      cadence: "daily",
      outputTags: [],
    });
    const digestB = await mockBridge.createSubscriptionDigest({
      name: "Digest Beta",
      scopeKind: "all",
      scopeSubscriptionIds: [],
      cadence: "daily",
      outputTags: [],
    });

    const origRun = mockBridge.runSubscriptionDigestNow.bind(mockBridge);
    const resolvers = new Map<string, () => void>();
    vi.spyOn(mockBridge, "runSubscriptionDigestNow").mockImplementation(
      (input) =>
        new Promise((resolve, reject) => {
          resolvers.set(input.digestId, () => {
            void origRun(input).then(resolve, reject);
          });
        }),
    );

    render(
      <SubscriptionsSettingsSection
        active
        bridge={mockBridge}
        onRefresh={vi.fn()}
        onClose={vi.fn()}
      />,
    );

    const runBtnA = await screen.findByTestId(`digest-run-${digestA.id}`);
    const runBtnB = await screen.findByTestId(`digest-run-${digestB.id}`);

    await user.click(runBtnA);
    await user.click(runBtnB);

    await waitFor(() => {
      expect(runBtnA).toBeDisabled();
      expect(runBtnB).toBeDisabled();
      expect(runBtnA).toHaveTextContent("生成中…");
      expect(runBtnB).toHaveTextContent("生成中…");
    });

    // Finish A while B is still in flight; B must stay disabled.
    resolvers.get(digestA.id)?.();
    await waitFor(() => {
      expect(runBtnA).not.toBeDisabled();
      expect(runBtnA).toHaveTextContent("立即生成");
    });
    expect(runBtnB).toBeDisabled();
    expect(runBtnB).toHaveTextContent("生成中…");

    // Finish B.
    resolvers.get(digestB.id)?.();
    await waitFor(() => {
      expect(runBtnB).not.toBeDisabled();
      expect(runBtnB).toHaveTextContent("立即生成");
    });
  });

  it("tests, creates, edits, and syncs webpage watch subscriptions with CSS selectors", async () => {
    const user = userEvent.setup();
    const mockBridge = new MockDesktopBridge({ seed: false, latencyMs: 0 });
    const spyTest = vi.spyOn(mockBridge, "testSubscriptionConnection");
    const spyCreate = vi.spyOn(mockBridge, "createSubscription");
    const spyUpdate = vi.spyOn(mockBridge, "updateSubscription");

    render(
      <SubscriptionsSettingsSection
        active
        bridge={mockBridge}
        onRefresh={vi.fn()}
        onClose={vi.fn()}
      />,
    );

    await user.click(await screen.findByTestId("sub-add-btn"));
    await user.click(screen.getByTestId("sub-tab-webpage"));

    expect(screen.getByTestId("sub-form-poll")).toHaveValue(3600);
    await user.type(
      screen.getByTestId("sub-webpage-url"),
      "https://status.example.com/changelog",
    );
    await user.type(screen.getByTestId("sub-form-name"), "Status Watch");
    await user.type(screen.getByTestId("sub-webpage-selector"), "#release-list");
    await user.type(screen.getByTestId("sub-webpage-excludes"), ".ads, .sidebar");
    await user.selectOptions(
      screen.getByTestId("sub-webpage-change-mode"),
      "snapshot_per_change",
    );

    await user.click(screen.getByTestId("sub-test-conn-btn"));
    await waitFor(() => {
      expect(screen.getByTestId("sub-test-result")).toHaveTextContent(
        "status.example.com Watch",
      );
    });
    expect(spyTest).toHaveBeenCalledWith(
      expect.objectContaining({
        kind: "web_page",
        webPageConfig: expect.objectContaining({
          url: "https://status.example.com/changelog",
          cssSelector: "#release-list",
          excludeSelectors: [".ads", ".sidebar"],
          changeMode: "snapshot_per_change",
        }),
      }),
    );

    await user.click(screen.getByTestId("sub-form-save"));
    await waitFor(() => {
      expect(screen.queryByTestId("sub-form")).not.toBeInTheDocument();
      expect(screen.getByTestId("sub-list")).toHaveTextContent("Status Watch");
    });
    expect(spyCreate).toHaveBeenCalledWith(
      expect.objectContaining({
        kind: "web_page",
        pollIntervalSec: 3600,
      }),
    );

    const subs = await mockBridge.listSubscriptions();
    const created = subs[0];
    expect(screen.getByTestId(`sub-row-${created.id}`)).toHaveTextContent(
      "选择器：#release-list",
    );

    // Edit changes selector and updates cleanly
    await user.click(screen.getByTestId(`sub-edit-${created.id}`));
    const selectorInput = screen.getByTestId("sub-webpage-selector");
    await user.clear(selectorInput);
    await user.type(selectorInput, "article.main");
    await user.click(screen.getByTestId("sub-form-save"));

    await waitFor(() => {
      expect(spyUpdate).toHaveBeenCalledWith(
        expect.objectContaining({
          id: created.id,
          webPageConfig: expect.objectContaining({
            cssSelector: "article.main",
          }),
        }),
      );
    });

    await user.click(screen.getByTestId(`sub-sync-${created.id}`));
    await waitFor(() => {
      expect(screen.getByTestId("sub-notice")).toHaveTextContent("新增收入 1 条");
    });
  });

  it("uses pickFolder for local_maildir subscriptions without rendering auth fields", async () => {
    const user = userEvent.setup();
    const mockBridge = new MockDesktopBridge({ seed: false, latencyMs: 0 });
    vi.spyOn(mockBridge, "pickFolder").mockResolvedValue("D:\\Mail\\Newsletters");
    const spyCreate = vi.spyOn(mockBridge, "createSubscription");

    render(
      <SubscriptionsSettingsSection
        active
        bridge={mockBridge}
        onRefresh={vi.fn()}
        onClose={vi.fn()}
      />,
    );

    await user.click(await screen.findByTestId("sub-add-btn"));
    await user.click(screen.getByTestId("sub-tab-maildir"));

    // No network/auth/IMAP password controls shown for local Maildir
    expect(screen.queryByTestId("sub-form-allow-private")).not.toBeInTheDocument();
    expect(screen.queryByTestId("sub-email-password")).not.toBeInTheDocument();
    expect(screen.getByTestId("sub-form-poll")).toHaveValue(600);

    await user.click(screen.getByTestId("sub-maildir-browse"));
    await waitFor(() => {
      expect(screen.getByTestId("sub-maildir-path")).toHaveValue(
        "D:\\Mail\\Newsletters",
      );
      expect(screen.getByTestId("sub-form-name")).toHaveValue("Newsletters");
    });

    await user.click(screen.getByTestId("sub-test-conn-btn"));
    await waitFor(() => {
      expect(screen.getByTestId("sub-test-result")).toHaveTextContent(
        "Newsletters",
      );
    });

    await user.click(screen.getByTestId("sub-form-save"));
    await waitFor(() => {
      expect(screen.getByTestId("sub-list")).toHaveTextContent(
        "本地目录：D:\\Mail\\Newsletters",
      );
    });
    expect(spyCreate).toHaveBeenCalledWith(
      expect.objectContaining({
        kind: "local_maildir",
        localMaildirConfig: expect.objectContaining({
          rootPath: "D:\\Mail\\Newsletters",
        }),
      }),
    );
  });
});
