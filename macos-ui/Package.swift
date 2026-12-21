// swift-tools-version: 6.0
import PackageDescription

let package = Package(
    name: "HandyUI",
    platforms: [
        .macOS(.v15)
    ],
    products: [
        .executable(name: "HandyUI", targets: ["HandyUI"])
    ],
    targets: [
        .executableTarget(
            name: "HandyUI",
            path: "Sources/HandyUI",
            swiftSettings: [
                .swiftLanguageMode(.v6)
            ]
        ),
        .testTarget(
            name: "HandyUITests",
            dependencies: ["HandyUI"],
            path: "Tests/HandyUITests",
            swiftSettings: [
                .swiftLanguageMode(.v6)
            ]
        )
    ]
)
