// nomad-se — Secure Enclave P-256 attestation helper for coyote-nomad.
// The private key never leaves the Secure Enclave. The key blob is a
// hardware-wrapped reference at NOMAD_SE_KEY_BLOB (default
// ~/.coyote-nomad/se_pcc.key, mode 0600).
import CryptoKit
import Foundation

let env = ProcessInfo.processInfo.environment
let keyPath = env["NOMAD_SE_KEY_BLOB"] ?? (NSHomeDirectory() + "/.coyote-nomad/se_pcc.key")
let keyURL = URL(fileURLWithPath: keyPath)

func emit(_ dict: [String: Any]) {
    let data = try! JSONSerialization.data(withJSONObject: dict, options: [.sortedKeys, .withoutEscapingSlashes])
    print(String(data: data, encoding: .utf8)!)
}

func fail(_ msg: String, code: Int32 = 2) -> Never {
    FileHandle.standardError.write(Data((msg + "\n").utf8))
    exit(code)
}

func fingerprint(_ pub: Data) -> String {
    SHA256.hash(data: pub).map { String(format: "%02x", $0) }.joined()
}

func existingKey() -> SecureEnclave.P256.Signing.PrivateKey? {
    guard FileManager.default.fileExists(atPath: keyURL.path) else { return nil }
    guard let blob = try? Data(contentsOf: keyURL) else { return nil }
    return try? SecureEnclave.P256.Signing.PrivateKey(dataRepresentation: blob)
}

func ensureKey() throws -> SecureEnclave.P256.Signing.PrivateKey {
    guard SecureEnclave.isAvailable else {
        throw NSError(domain: "nomad-se", code: 1,
                      userInfo: [NSLocalizedDescriptionKey: "Secure Enclave is unavailable"])
    }
    if let k = existingKey() { return k }
    try FileManager.default.createDirectory(at: keyURL.deletingLastPathComponent(),
                                            withIntermediateDirectories: true)
    let k = try SecureEnclave.P256.Signing.PrivateKey()
    try k.dataRepresentation.write(to: keyURL, options: [.atomic])
    try FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: keyURL.path)
    return k
}

let args = CommandLine.arguments
guard args.count >= 2 else {
    fail("usage: nomad-se <status|ensure|public-key|attest MSG|verify MSG PUB_B64 SIG_B64>")
}
do {
    switch args[1] {
    case "status":
        let k = existingKey()
        emit([
            "secure_enclave": SecureEnclave.isAvailable,
            "key_present": k != nil,
            "key_blob": keyPath,
            "public_key": k.map { $0.publicKey.x963Representation.base64EncodedString() } ?? "",
            "key_fingerprint": k.map { fingerprint($0.publicKey.x963Representation) } ?? "",
        ])
    case "ensure", "public-key":
        let k = try ensureKey()
        let pub = k.publicKey.x963Representation
        emit([
            "secure_enclave": true,
            "attestation_class": "secure-enclave-p256",
            "platform": "apple-secure-enclave",
            "public_key": pub.base64EncodedString(),
            "key_fingerprint": fingerprint(pub),
            "key_blob": keyPath,
        ])
    case "attest":
        guard args.count == 3 else { fail("usage: nomad-se attest MESSAGE") }
        let message = args[2]
        let k = try ensureKey()
        let pub = k.publicKey.x963Representation
        let sig = try k.signature(for: Data(message.utf8))
        emit([
            "attestation_class": "secure-enclave-p256",
            "platform": "apple-secure-enclave",
            "alg": "ES256",
            "public_key": pub.base64EncodedString(),
            "key_fingerprint": fingerprint(pub),
            "message": message,
            "sig": sig.derRepresentation.base64EncodedString(),
        ])
    case "verify":
        guard args.count == 5 else { fail("usage: nomad-se verify MESSAGE PUB_B64 SIG_B64") }
        let message = args[2]
        guard let pubData = Data(base64Encoded: args[3]),
              let sigData = Data(base64Encoded: args[4]) else { fail("bad base64") }
        let pub = try P256.Signing.PublicKey(x963Representation: pubData)
        let sig = try P256.Signing.ECDSASignature(derRepresentation: sigData)
        let ok = pub.isValidSignature(sig, for: Data(message.utf8))
        emit(["verify": ok ? "ok" : "fail", "key_fingerprint": fingerprint(pubData)])
        exit(ok ? 0 : 1)
    default:
        fail("unknown command \(args[1])")
    }
} catch {
    fail("\(error)")
}
