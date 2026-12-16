import { useI18n } from "../i18n";

interface SearchFieldProps {
  value: string;
  onChange: (value: string) => void;
  placeholder?: string;
}

export function SearchField({ value, onChange, placeholder }: SearchFieldProps) {
  const { t } = useI18n();
  return (
    <div className="search-field" role="search">
      <svg
        className="search-icon"
        viewBox="0 0 24 24"
        width="16"
        height="16"
        fill="none"
        aria-hidden="true"
      >
        <circle cx="10.5" cy="10.5" r="6" stroke="currentColor" strokeWidth="1.5" />
        <path
          d="m15 15 4.5 4.5"
          stroke="currentColor"
          strokeWidth="1.5"
          strokeLinecap="round"
        />
      </svg>
      <label className="sr-only" htmlFor="library-search">
        {t("lib.search.label")}
      </label>
      <input
        id="library-search"
        type="search"
        value={value}
        placeholder={placeholder ?? t("lib.search.placeholder")}
        autoComplete="off"
        onChange={(event) => onChange(event.target.value)}
      />
      {value ? (
        <button
          type="button"
          className="search-clear"
          aria-label={t("lib.search.clear")}
          onClick={() => onChange("")}
        >
          ×
        </button>
      ) : null}
    </div>
  );
}
