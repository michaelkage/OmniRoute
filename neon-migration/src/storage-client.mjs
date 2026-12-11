import { S3Client } from "@aws-sdk/client-s3";

/**
 * Create the branch-scoped Neon Object Storage client.
 *
 * WHEN_REQUIRED prevents recent AWS SDK releases from signing an automatic
 * checksum for an empty presigned request body. That checksum cannot describe
 * the browser's actual file body, so Neon rejects the resulting upload.
 */
export function createMigrationStorageClient(env = process.env) {
  return new S3Client({
    region: env.AWS_REGION || "us-east-2",
    endpoint: env.AWS_ENDPOINT_URL_S3,
    forcePathStyle: true,
    requestChecksumCalculation: "WHEN_REQUIRED",
    responseChecksumValidation: "WHEN_REQUIRED",
    credentials: {
      accessKeyId: env.AWS_ACCESS_KEY_ID,
      secretAccessKey: env.AWS_SECRET_ACCESS_KEY,
    },
  });
}
