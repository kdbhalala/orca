// Harmless workload for the harness: holds <MB> of touched memory, prints "ready", then idles.
const mb = Number(process.argv[2] ?? 50);
const buffer = Buffer.alloc(mb * 1024 * 1024, 1);
console.log(`ready alloc=${mb}MB bytes=${buffer.length}`);
setInterval(() => {}, 1000);
