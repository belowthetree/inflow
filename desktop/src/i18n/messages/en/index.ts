import { enAgent } from "./agent";
import { enCatalog } from "./catalog";
import { enCommon } from "./common";
import { enErrors } from "./errors";
import { enLibrary } from "./library";
import { enPresenters } from "./presenters";
import { enSearch } from "./search";
import { enSettings } from "./settings";
import { enSettingsMore } from "./settingsMore";
import { enShell } from "./shell";
import { enTasks } from "./tasks";

export const EN_MODULES: Readonly<Record<string, Record<string, string>>> = {
  common: enCommon,
  catalog: enCatalog,
  errors: enErrors,
  shell: enShell,
  search: enSearch,
  library: enLibrary,
  presenters: enPresenters,
  agent: enAgent,
  tasks: enTasks,
  settings: enSettings,
  settingsMore: enSettingsMore,
};

export const en = {
  ...enCommon,
  ...enCatalog,
  ...enErrors,
  ...enShell,
  ...enSearch,
  ...enLibrary,
  ...enPresenters,
  ...enAgent,
  ...enTasks,
  ...enSettings,
  ...enSettingsMore,
} as const satisfies Record<string, string>;
