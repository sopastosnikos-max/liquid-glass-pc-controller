plugins {
    id("com.android.application")
}

android {
    namespace = "com.liquidglass.pccontroller"
    compileSdk = 34

    defaultConfig {
        applicationId = "com.liquidglass.pccontroller"
        minSdk = 26
        targetSdk = 34
        versionCode = 2
        versionName = "1.1"
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
}
