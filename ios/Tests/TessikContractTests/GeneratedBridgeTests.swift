import Foundation
import XCTest
import TessikContract

final class GeneratedBridgeTests: XCTestCase {
    /// Repository root resolved from this source file's fixed layout:
    /// `ios/Tests/TessikContractTests/GeneratedBridgeTests.swift` is four
    /// parent levels below the repository root.
    private static let repoRoot: URL = URL(fileURLWithPath: #filePath)
        .deletingLastPathComponent() // GeneratedBridgeTests.swift -> TessikContractTests
        .deletingLastPathComponent() // TessikContractTests -> Tests
        .deletingLastPathComponent() // Tests -> ios
        .deletingLastPathComponent() // ios -> repository root

    func testGeneratedBridgeScriptMatchesCommittedBundle() throws {
        let url = Self.repoRoot
            .appendingPathComponent("resources")
            .appendingPathComponent("bridge")
            .appendingPathComponent("bridge.js")
        let data = try Data(contentsOf: url)
        let fileText = try XCTUnwrap(String(data: data, encoding: .utf8))

        XCTAssertFalse(fileText.isEmpty)
        XCTAssertEqual(TessikGeneratedBridge.frameBridgeScript, fileText)
        XCTAssertEqual(
            Data(TessikGeneratedBridge.frameBridgeScript.utf8),
            data
        )
    }

    func testGeneratedBridgeHashIsLowercaseHexSha256() {
        let hash = TessikGeneratedBridge.frameBridgeSha256
        XCTAssertEqual(hash.count, 64)
        let hexCharacters = CharacterSet(charactersIn: "0123456789abcdef")
        XCTAssertNil(hash.unicodeScalars.first { !hexCharacters.contains($0) })
    }
}
