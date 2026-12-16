import "@testing-library/jest-dom/vitest";
import { cleanup } from "@testing-library/react";
import { afterEach, beforeEach } from "vitest";
import { resetLocaleForTests } from "../i18n/locale";

// Pin jsdom's default `en-US` to `zh-CN` so existing Chinese-assertion tests
// stay deterministic while i18n unit tests explicitly pass `null` or `"en"`.
resetLocaleForTests("zh-CN");

beforeEach(() => {
  resetLocaleForTests("zh-CN");
});

afterEach(() => {
  cleanup();
  resetLocaleForTests("zh-CN");
});
