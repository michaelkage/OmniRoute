import { S3Client, PutBucketCorsCommand } from "@aws-sdk/client-s3";

const origin = process.env.OMNIROUTE_MIGRATION_PORTAL_ORIGIN;
const bucket = process.env.OMNIROUTE_MIGRATION_BUCKET || "uploads";
const endpoint = process.env.AWS_ENDPOINT_URL_S3;
const region = process.env.AWS_REGION || "us-east-2";
const accessKeyId = process.env.AWS_ACCESS_KEY_ID;
const secretAccessKey = process.env.AWS_SECRET_ACCESS_KEY;

if (!origin || !endpoint || !accessKeyId || !secretAccessKey) {
  throw new Error("Set OMNIROUTE_MIGRATION_PORTAL_ORIGIN and the Neon AWS_* variables before configuring bucket CORS.");
}
const parsed = new URL(origin);
if (parsed.protocol !== "https:" || parsed.origin !== origin) {
  throw new Error("Portal origin must be an exact HTTPS origin without a path.");
}
const s3 = new S3Client({
  region,
  endpoint,
  forcePathStyle: true,
  credentials: { accessKeyId, secretAccessKey },
});
await s3.send(new PutBucketCorsCommand({
  Bucket: bucket,
  CORSConfiguration: {
    CORSRules: [{
      AllowedOrigins: [origin],
      AllowedMethods: ["PUT", "GET", "HEAD"],
      AllowedHeaders: ["content-type", "x-amz-meta-sha256", "x-amz-meta-migrationid"],
      ExposeHeaders: ["ETag"],
      MaxAgeSeconds: 3600,
    }],
  },
}));
console.log(`Configured private bucket CORS for ${origin} on ${bucket}.`);
