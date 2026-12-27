#include <smallthingz/desktop_ui.hpp>
#include <QScreen>
#include <QStyleFactory>
#include <QTemporaryDir>
#include <cstdio>

#define CHECK(expr) do { if (!(expr)) { std::fprintf(stderr, "DESKTOP_UI initializer failed at %d: %s\n", __LINE__, #expr); return 1; } } while(false)
int main(int argc,char** argv) {
    QTemporaryDir root;
    CHECK(root.isValid());
    const auto config=root.filePath("config"),system=root.filePath("system"),data=root.filePath("data");
    for(const auto& path:{config,system,data})CHECK(QDir().mkpath(path));
    CHECK(qputenv("XDG_CONFIG_HOME",config.toUtf8()));
    CHECK(qputenv("XDG_CONFIG_DIRS",system.toUtf8()));
    CHECK(qputenv("XDG_DATA_HOME",data.toUtf8()));
    CHECK(qputenv("XDG_CURRENT_DESKTOP","smallthingz-fixture"));
    qunsetenv("QT_QPA_PLATFORMTHEME");
    QApplication app(argc,argv);
    CHECK(app.platformName()=="offscreen" && app.primaryScreen());
    bool scaleOk=false;
    const auto scale=qEnvironmentVariable("QT_SCALE_FACTOR").toDouble(&scaleOk);
    CHECK(scaleOk && (scale==1.0 || scale==2.0));
    CHECK(qFuzzyCompare(app.primaryScreen()->devicePixelRatio(),scale));
    const auto activeName=app.style()->objectName();
    const auto requested=qEnvironmentVariable("QT_STYLE_OVERRIDE");
    CHECK(!requested.isEmpty() && activeName.compare(requested,Qt::CaseInsensitive)==0);
    std::unique_ptr<QStyle> expected(QStyleFactory::create(activeName));
    CHECK(expected);
    const auto nativePalette=app.palette();
    const auto nativeFont=app.font();
    smallthingz::DesktopUi desktop(app);
    auto* proxy=dynamic_cast<smallthingz::SharpMenuStyle*>(app.style());
    CHECK(proxy && proxy->baseStyle());
    CHECK(proxy->baseStyle()->objectName().compare(expected->objectName(),Qt::CaseInsensitive)==0);
    CHECK(QByteArray(proxy->baseStyle()->metaObject()->className())==expected->metaObject()->className());
    CHECK(app.palette()==nativePalette && app.font()==nativeFont);
    CHECK(desktop.themeMode()==smallthingz::ThemeMode::System);
    QPushButton button("Native button");
    CHECK(button.style()->pixelMetric(QStyle::PM_ButtonMargin,nullptr,&button)==expected->pixelMetric(QStyle::PM_ButtonMargin,nullptr,&button));
    auto changed=nativePalette;
    changed.setColor(QPalette::Window,QColor(19,23,29));
    changed.setColor(QPalette::WindowText,QColor(222,224,228));
    app.setPalette(changed);
    QApplication::processEvents();
    CHECK(app.palette()==changed);
    for(auto group:{QPalette::Active,QPalette::Inactive,QPalette::Disabled}) {
        CHECK(QToolTip::palette().color(group,QPalette::ToolTipText)==changed.color(group,QPalette::WindowText));
        CHECK(QToolTip::palette().color(group,QPalette::ToolTipBase)==
              smallthingz::ChromePalette::color(changed,group,smallthingz::ChromePalette::Region::Chrome));
    }
    CHECK(!QFileInfo(QDir(config).filePath("kdeglobals")).exists());
    std::fprintf(stderr,"DESKTOP_UI INITIALIZER PASS active native style clone, native palette/font, live tooltip palette, scale %.0f\n",scale);
    return 0;
}
#undef CHECK
