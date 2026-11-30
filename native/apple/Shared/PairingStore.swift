// Where the phone keeps what pairing gave it (ADR-10): the device token, the daemon's certificate
// fingerprint to pin, and the addresses to reach it. All of it is one Keychain item, so the token
// never touches UserDefaults or a file. `ThisDeviceOnly` keeps it out of iCloud Keychain and device
// backups: a restored phone has to pair again, which is the safe default for a credential.

import Foundation
import Security

struct StoredPairing: Codable, Equatable {
    var token: String
    var deviceId: String
    var deviceName: String
    var fingerprint: String
    var addresses: [String]

    init(_ credentials: Credentials) {
        token = credentials.token
        deviceId = credentials.deviceId
        deviceName = credentials.deviceName
        fingerprint = credentials.fingerprint
        addresses = credentials.addresses
    }
}

enum PairingStore {
    struct Failure: Error, CustomStringConvertible {
        let status: OSStatus
        var description: String {
            (SecCopyErrorMessageString(status, nil) as String?) ?? "Keychain error \(status)"
        }
    }

    private static let service = "ai.openthrottle.apex.pairing"
    private static let account = "daemon"

    private static var query: [String: Any] {
        [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
        ]
    }

    static func save(_ pairing: StoredPairing) throws {
        let data = try JSONEncoder().encode(pairing)
        let update = SecItemUpdate(query as CFDictionary, [kSecValueData as String: data] as CFDictionary)
        if update == errSecSuccess { return }
        guard update == errSecItemNotFound else { throw Failure(status: update) }
        var item = query
        item[kSecValueData as String] = data
        item[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
        let added = SecItemAdd(item as CFDictionary, nil)
        guard added == errSecSuccess else { throw Failure(status: added) }
    }

    static func load() -> StoredPairing? {
        var request = query
        request[kSecReturnData as String] = true
        request[kSecMatchLimit as String] = kSecMatchLimitOne
        var result: CFTypeRef?
        guard SecItemCopyMatching(request as CFDictionary, &result) == errSecSuccess,
              let data = result as? Data
        else { return nil }
        return try? JSONDecoder().decode(StoredPairing.self, from: data)
    }

    /// Forget the pairing. The daemon still lists this phone until it is revoked there.
    static func delete() {
        SecItemDelete(query as CFDictionary)
    }
}
