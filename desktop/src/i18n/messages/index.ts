import type { Locale } from "../types";
import { en } from "./en";
import { zhCN } from "./zh-CN";

export type Messages = typeof zhCN;
export type MessageKey = keyof Messages;

export const MESSAGES: Record<Locale, Record<MessageKey, string>> = {
  "zh-CN": zhCN,
  en,
};
