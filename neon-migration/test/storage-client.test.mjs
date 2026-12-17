import test from "node:test";
import assert from "node:assert/strict";
import { PutObjectCommand } from "@aws-sdk/client-s3";
import { getSignedUrl } from "@aws-sdk/s3-request-presigner";
import { createMigrationStorageClient } from "../src/storage-client.mjs";

test("presigned browser uploads do not bind an empty-body SDK checksum", async () => {
  const client = createMigrationStorageClient({
    AWS_REGION: "us-east-2",
    AWS_ENDPOINT_URL_S3: "https://br-test.storage.c-9.us-east-2.aws.neon.tech",
    AWS_ACCESS_KEY_ID: "test-access-key",
    AWS_SECRET_ACCESS_KEY: "test-secret-key",
  });

  try {
    assert.equal(await client.config.requestChecksumCalculation(), "WHEN_REQUIRED");
    assert.equal(await client.config.responseChecksumValidation(), "WHEN_REQUIRED");

    const signedUrl = await getSignedUrl(
      client,
      new PutObjectCommand({
        Bucket: "omniroute-migrations",
        Key: "omniroute/migrations/test/source",
        ContentType: "application/octet-stream",
        Metadata: {
          sha256: "a".repeat(64),
          migrationid: "00000000-0000-4000-8000-000000000000",
        },
      }),
      { expiresIn: 3600 },
    );

    const parsed = new URL(signedUrl);
    for (const key of parsed.searchParams.keys()) {
      assert.doesNotMatch(key.toLowerCase(), /checksum/);
    }
    assert.doesNotMatch(parsed.searchParams.get("X-Amz-SignedHeaders") || "", /x-amz-checksum/i);
  } finally {
    client.destroy();
  }
});
