// swift-tools-version: 6.0
import PackageDescription

let package = Package(
    name: "Tessik",
    platforms: [
        .iOS(.v17),
    ],
    products: [
        .library(
            name: "TessikContract",
            targets: ["TessikContract"]
        ),
    ],
    targets: [
        .target(
            name: "TessikContract",
            path: "Sources/TessikContract"
        ),
        .testTarget(
            name: "TessikContractTests",
            dependencies: ["TessikContract"]
        ),
    ]
)
