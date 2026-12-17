import Foundation
import XCTest
import TessikContract

final class ContractFixtureTests: XCTestCase {
    /// Repository root resolved from this source file's fixed layout:
    /// `ios/Tests/TessikContractTests/ContractFixtureTests.swift` is four
    /// parent levels below the repository root.
    private static let repoRoot: URL = URL(fileURLWithPath: #filePath)
        .deletingLastPathComponent() // ContractFixtureTests.swift -> TessikContractTests
        .deletingLastPathComponent() // TessikContractTests -> Tests
        .deletingLastPathComponent() // Tests -> ios
        .deletingLastPathComponent() // ios -> repository root

    private func loadFixture(_ name: String) throws -> String {
        let url = Self.repoRoot
            .appendingPathComponent("contract")
            .appendingPathComponent("fixtures")
            .appendingPathComponent(name)
        let data = try Data(contentsOf: url)
        return try XCTUnwrap(String(data: data, encoding: .utf8))
    }

    private func assertRoundTrip<T: Codable>(
        _ value: T,
        equalsFixture fixtureText: String,
        file: StaticString = #filePath,
        line: UInt = #line
    ) throws {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys, .withoutEscapingSlashes]
        let encoded = try encoder.encode(value)
        let encodedString = try XCTUnwrap(
            String(data: encoded, encoding: .utf8),
            file: file,
            line: line
        )
        let expected = fixtureText.trimmingCharacters(in: .whitespacesAndNewlines)
        XCTAssertEqual(encodedString, expected, file: file, line: line)
        XCTAssertEqual(encoded, Data(expected.utf8), file: file, line: line)
    }

    func testMetaFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("meta.json")
        let meta = try JSONDecoder().decode(MetaResponse.self, from: Data(fixtureText.utf8))

        XCTAssertEqual(meta.hubName, "Tessik")
        XCTAssertEqual(meta.protocolVersion, "1.0.0")

        try assertRoundTrip(meta, equalsFixture: fixtureText)
    }

    func testErrorFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("error.json")
        let envelope = try JSONDecoder().decode(ErrorEnvelope.self, from: Data(fixtureText.utf8))

        XCTAssertEqual(envelope.error.code.rawValue, "invalid_command")
        XCTAssertEqual(envelope.error.message, "command is invalid")
        XCTAssertEqual(
            envelope.error.requestId,
            "0190d8f0-0000-7000-8000-000000000000"
        )
        XCTAssertFalse(envelope.error.retryable)

        try assertRoundTrip(envelope, equalsFixture: fixtureText)
    }

    func testErrorWithoutRequestIdFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("error_without_request_id.json")
        let envelope = try JSONDecoder().decode(ErrorEnvelope.self, from: Data(fixtureText.utf8))

        XCTAssertEqual(envelope.error.code.rawValue, "rate_limited")
        XCTAssertEqual(envelope.error.message, "too many requests")
        XCTAssertNil(envelope.error.requestId)
        XCTAssertTrue(envelope.error.retryable)

        try assertRoundTrip(envelope, equalsFixture: fixtureText)
    }

    func testErrorCodeRawValues() {
        let rawValues = [
            "invalid_command",
            "unauthorized",
            "forbidden",
            "not_found",
            "conflict",
            "protocol_incompatible",
            "rate_limited",
            "internal",
        ]

        for rawValue in rawValues {
            let code = ErrorCode(rawValue: rawValue)
            XCTAssertNotNil(code, "missing ErrorCode raw value: \(rawValue)")
            XCTAssertEqual(code?.rawValue, rawValue)
        }
    }
}
