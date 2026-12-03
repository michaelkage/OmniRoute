import { defineConfig } from "@neon/config/v1";

export default defineConfig({
  buckets: {
    "omniroute-migrations": { access: "private" },
  },
  functions: {
    omnimigrate: {
      name: "OmniRoute migration API",
      source: "src/index.mjs",
      env: {
        OMNIROUTE_MIGRATION_SECRET: {
          value: process.env.OMNIROUTE_MIGRATION_SECRET,
          required: true,
        },
        OMNIROUTE_MIGRATION_PORTAL_ORIGIN: {
          value: process.env.OMNIROUTE_MIGRATION_PORTAL_ORIGIN ?? "https://michaelkage.github.io",
          required: true,
        },
        OMNIROUTE_MIGRATION_MAX_BYTES: {
          value: process.env.OMNIROUTE_MIGRATION_MAX_BYTES ?? String(128 * 1024 * 1024),
          required: true,
        },
        OMNIROUTE_MIGRATION_MAX_JSON_BYTES: {
          value: process.env.OMNIROUTE_MIGRATION_MAX_JSON_BYTES ?? String(8 * 1024 * 1024),
          required: true,
        },
        OMNIROUTE_MIGRATION_BUCKET: {
          value: process.env.OMNIROUTE_MIGRATION_BUCKET ?? "omniroute-migrations",
          required: true,
        },
      },
    },
  },
  triggers: {
    "hourly-migration-cleanup": {
      type: "schedule",
      function: "omnimigrate",
      cron: "0 * * * *",
      functionPath: "/internal/cleanup",
    },
  },
});
