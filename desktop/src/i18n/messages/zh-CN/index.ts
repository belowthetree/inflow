import { zhAgent } from "./agent";
import { zhCatalog } from "./catalog";
import { zhCommon } from "./common";
import { zhErrors } from "./errors";
import { zhLibrary } from "./library";
import { zhPresenters } from "./presenters";
import { zhSearch } from "./search";
import { zhSettings } from "./settings";
import { zhSettingsMore } from "./settingsMore";
import { zhShell } from "./shell";
import { zhSubscriptions } from "./subscriptions";
import { zhTasks } from "./tasks";

export const ZH_MODULES: Readonly<Record<string, Record<string, string>>> = {
  common: zhCommon,
  catalog: zhCatalog,
  errors: zhErrors,
  shell: zhShell,
  search: zhSearch,
  library: zhLibrary,
  presenters: zhPresenters,
  agent: zhAgent,
  tasks: zhTasks,
  settings: zhSettings,
  settingsMore: zhSettingsMore,
  subscriptions: zhSubscriptions,
};

export const zhCN = {
  ...zhCommon,
  ...zhCatalog,
  ...zhErrors,
  ...zhShell,
  ...zhSearch,
  ...zhLibrary,
  ...zhPresenters,
  ...zhAgent,
  ...zhTasks,
  ...zhSettings,
  ...zhSettingsMore,
  ...zhSubscriptions,
} as const satisfies Record<string, string>;
