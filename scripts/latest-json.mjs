// Writes latest.json, the file installed copies of the old Tauri app ask for updates
// (`releases/latest/download/latest.json`), from the signed bundles in a folder:
//
//   node scripts/latest-json.mjs dist 2.0.0
//
// Each platform points at the bundle that updater knows how to install: the .app.tar.gz on
// macOS, the AppImage on Linux, the NSIS setup .exe on Windows. A missing bundle or signature
// stops it, since a latest.json that names a file the release does not have breaks updates.
import { readdirSync, readFileSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'

const [dir, version] = process.argv.slice(2)
if (!dir || !version) {
  console.error('usage: node scripts/latest-json.mjs <dist> <version>')
  process.exit(1)
}
const files = readdirSync(dir)
const base = `https://github.com/AVMG20/gitnoob/releases/download/v${version}`

function entry(suffix) {
  const name = files.find((f) => f.endsWith(suffix))
  if (!name || !files.includes(`${name}.sig`)) {
    console.error(`no signed bundle ending in ${suffix} in ${dir}: ${files.join(', ')}`)
    process.exit(1)
  }
  return { signature: readFileSync(join(dir, `${name}.sig`), 'utf8').trim(), url: `${base}/${name}` }
}

const mac = entry('.app.tar.gz')
const linux = entry('.AppImage')
const windows = entry('-setup.exe')
const latest = {
  version,
  notes: `gitnoob ${version}. See the release page for what changed and for the installers.`,
  pub_date: new Date().toISOString(),
  platforms: {
    'darwin-aarch64': mac,
    'darwin-x86_64': mac,
    'darwin-aarch64-app': mac,
    'darwin-x86_64-app': mac,
    'linux-x86_64': linux,
    'linux-x86_64-appimage': linux,
    'windows-x86_64': windows,
    'windows-x86_64-nsis': windows
  }
}
writeFileSync(join(dir, 'latest.json'), JSON.stringify(latest, null, 2) + '\n')
console.log(`latest.json for ${version}: ${Object.keys(latest.platforms).join(', ')}`)
