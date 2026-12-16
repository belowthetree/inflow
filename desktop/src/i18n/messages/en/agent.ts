import type { zhAgent } from "../zh-CN/agent";

export const enAgent = {
  "agent.panel.ariaLabel": "Agent chat workspace",
  "agent.panel.title": "Agent Chat",
  "agent.panel.subtitle":
    "Search, synthesize, and cite sources from your local Library.",
  "agent.panel.historyAriaLabel": "View session history",
  "agent.panel.history": "History",
  "agent.panel.newChat": "New chat",

  "agent.composer.label": "Ask Agent",
  "agent.composer.placeholder": "Ask your Library…",
  "agent.composer.allowWrites": "Allow writes for this turn",
  "agent.composer.allowWritesHint":
    "Lets Agent add or edit items and memory entries in this message; high-risk actions still require confirmation",
  "agent.composer.shortcutHint": "Enter to send · Shift + Enter for newline",
  "agent.composer.mockNotice": "In-memory demo · Conversation clears on refresh",
  "agent.composer.ephemeralNotice": "Chat history is not saved for this session",
  "agent.composer.stop": "Stop generating",
  "agent.composer.sendAriaLabel": "Send question",
  "agent.composer.thinking": "Thinking…",
  "agent.composer.send": "Send",

  "agent.history.title": "Session history",
  "agent.history.count.one": "{count} session",
  "agent.history.count.other": "{count} sessions",
  "agent.history.loading": "Loading session history…",
  "agent.history.retry": "Retry",
  "agent.history.empty":
    "No session history yet. Send your first question to see it here.",
  "agent.history.messageCount.one": "{count} message",
  "agent.history.messageCount.other": "{count} messages",
  "agent.history.readFailed": "Unable to read session history.",
  "agent.history.loadFailed": "Unable to load session history.",

  "agent.suggestion.summarize": "Summarize my Library",
  "agent.suggestion.projectNotes": "Find project-related notes",
  "agent.suggestion.todos": "What are my to-dos?",

  "agent.welcome.title": "Find answers in your own Library",
  "agent.welcome.description":
    "Ask a question and Agent will search your local items with clickable citations.",
  "agent.welcome.mockHint":
    "Running in-memory demo; replies do not come from a real model.",
  "agent.welcome.suggestionsAriaLabel": "Sample questions",

  "agent.message.userAriaLabel": "Your message",
  "agent.message.agentAriaLabel": "Agent reply",
  "agent.message.userName": "You",
  "agent.message.agentName": "inflow Agent",
  "agent.message.steps.one": "{mode} · {count} step",
  "agent.message.steps.other": "{mode} · {count} steps",
  "agent.message.streaming": "Generating",

  "agent.citations.heading": "Sources",
  "agent.citations.listAriaLabel": "Answer citations",
  "agent.citations.openAriaLabel": "Open citation {index}: {title}",

  "agent.error.title": "Could not finish this question",
  "agent.error.retry": "Retry last question",

  "agent.presentation.relationGraphAriaLabel": "Item relation graph",
  "agent.presentation.folderChildrenAriaLabel": "Key folder entries",
  "agent.presentation.secretHint":
    "Encrypted secret item · Open details to decrypt locally on demand",
  "agent.presentation.folderMeta": "{files} · {dirs}",
  "agent.presentation.fileCount.one": "{count} file",
  "agent.presentation.fileCount.other": "{count} files",
  "agent.presentation.dirCount.one": "{count} subfolder",
  "agent.presentation.dirCount.other": "{count} subfolders",
  "agent.presentation.openWebpageAriaLabel": "Open original webpage: {title}",
  "agent.presentation.openWebpage": "Open webpage ↗",
  "agent.presentation.compareSubject": "Item",
  "agent.presentation.viewItem": "View item",
  "agent.presentation.followupsHeading": "Continue exploring",

  "agent.stream.connecting": "Connecting to model…",
  "agent.stream.interrupted": "Response interrupted.",
  "agent.stream.failed": "Agent cannot answer right now. Please try again later.",
} as const satisfies Record<keyof typeof zhAgent, string>;
