import { defineConfig } from "@neon/config/v1";

export default defineConfig({
  buckets: {
    uploads: {},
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
          value: process.env.OMNIROUTE_MIGRATION_MAX_BYTES ?? "4294967296",
          required: true,
        },
        OMNIROUTE_MIGRATION_MAX_JSON_BYTES: {\n          value: process.env.OMNIROUTE_MIGRATION_MAX_JSON_BYTES ?? String(32 * 1024 * 1024),\n          required: true,\n        },\n        OMNIROUTE_MIGRATION_BUCKET: {
          value: process.env.OMNIROUTE_MIGRATION_BUCKET ?? "uploads",
          required: true,
        },
      },
    },
  },
});
