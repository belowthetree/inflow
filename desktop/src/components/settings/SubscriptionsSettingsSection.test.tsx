import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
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
});
