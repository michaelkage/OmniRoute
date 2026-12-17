import fs from "node:fs";
import dotenv from "dotenv";
import { S3Client, PutBucketCorsCommand, GetBucketCorsCommand } from "@aws-sdk/client-s3";
import { buildMigrationCorsConfiguration, migrationCorsAllows } from "../src/cors.mjs";

dotenv.config({ path: process.env.OMNIROUTE_ENV_FILE || (fs.existsSync(".env") ? ".env" : ".env.local") });

const origin = process.env.OMNIROUTE_MIGRATION_PORTAL_ORIGIN;
const bucket = process.env.OMNIROUTE_MIGRATION_BUCKET || "omniroute-migrations";
const endpoint = process.env.AWS_ENDPOINT_URL_S3;
const region = process.env.AWS_REGION || "us-east-2";
const accessKeyId = process.env.AWS_ACCESS_KEY_ID;
const secretAccessKey = process.env.AWS_SECRET_ACCESS_KEY;

if (!origin || !endpoint || !accessKeyId || !secretAccessKey) {
  throw new Error("Set OMNIROUTE_MIGRATION_PORTAL_ORIGIN and the Neon AWS_* variables before configuring bucket CORS.");
}

const s3 = new S3Client({
  region, endpoint, forcePathStyle: true,
  requestChecksumCalculation: "WHEN_REQUIRED",
  responseChecksumValidation: "WHEN_REQUIRED",
  credentials: { accessKeyId, secretAccessKey },
});

// Keep the CORS document to the required S3 schema fields. Optional
// response-exposure and cache fields are not needed by the upload protocol.
const configuration = buildMigrationCorsConfiguration(origin);

await s3.send(new PutBucketCorsCommand({ Bucket: bucket, CORSConfiguration: configuration }));
const applied = await s3.send(new GetBucketCorsCommand({ Bucket: bucket }));
if (!migrationCorsAllows(applied, origin)) {
  throw new Error("CORS read-back did not permit the configured origin, upload methods, and signed headers.");
}
console.log("Verified private bucket CORS for " + origin + " on " + bucket + ".");
