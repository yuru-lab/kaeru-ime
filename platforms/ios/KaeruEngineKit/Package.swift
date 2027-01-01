// swift-tools-version: 5.9
import PackageDescription

let package = Package(
    name: "KaeruEngineKit",
    platforms: [
        .iOS(.v16),
        .macOS(.v13),
    ],
    products: [
        .library(
            name: "KaeruEngineKit",
            targets: ["KaeruEngineKit"]
        ),
    ],
    targets: [
        .systemLibrary(
            name: "CKaeruEngine",
            path: "Sources/CKaeruEngine"
        ),
        .target(
            name: "KaeruEngineKit",
            dependencies: ["CKaeruEngine"],
            path: "Sources/KaeruEngineKit"
        ),
        .testTarget(
            name: "KaeruEngineKitTests",
            dependencies: ["KaeruEngineKit"],
            path: "Tests/KaeruEngineKitTests"
        ),
    ]
)
