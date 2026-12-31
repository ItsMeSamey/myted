#include <smallthingz/desktop_ui.hpp>
#include <QAccessible>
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
    // Exercise the generic QMenu path without MyTed-specific properties.
    // A later shortcut needs room even when the first action has none.
    for(auto direction:{Qt::LeftToRight,Qt::RightToLeft}) {
        QMenu menu;
        menu.setLayoutDirection(direction);
        menu.addAction("A reasonably long first menu action");
        auto *action=menu.addAction("Later");
        action->setShortcut(QKeySequence("Ctrl+Shift+Alt+K"));
        action->setShortcutVisibleInContextMenu(true);
        menu.ensurePolished();
        auto *popup=QAccessible::queryAccessibleInterface(&menu);
        CHECK(popup && popup->role()==QAccessible::PopupMenu && popup->childCount()==2);
        auto *entry=popup->child(1);
        CHECK(entry && entry->role()==QAccessible::MenuItem);
        CHECK(entry->text(QAccessible::Name)==action->text());
        CHECK(!entry->state().disabled);
        action->setEnabled(false);
        CHECK(entry->state().disabled);
        action->setEnabled(true);
        menu.resize(menu.sizeHint());
        const auto row=menu.actionGeometry(action);
        const auto keys=action->shortcut().toString(QKeySequence::NativeText);
        const auto fm=menu.fontMetrics();
        CHECK(row.width()>=fm.horizontalAdvance(action->text())+fm.horizontalAdvance(keys)+12);

        QStyleOptionMenuItem item;
        item.initFrom(&menu);
        item.rect=QRect(0,row.top(),menu.width(),row.height());
        item.menuItemType=QStyleOptionMenuItem::Normal;
        item.state=QStyle::State_Enabled;
        item.font=menu.font();
        auto paint=[&](const QString &text) {
            QImage image(menu.size(),QImage::Format_ARGB32);
            image.fill(Qt::transparent);
            QPainter painter(&image);
            item.text=text;
            menu.style()->drawControl(QStyle::CE_MenuItem,&item,&painter,&menu);
            return image;
        };
        const auto plain=paint(action->text());
        const auto shown=paint(action->text()+"\t"+keys);
        const int y=row.center().y();
        CHECK(shown.pixelColor(0,y).alpha()==0 && shown.pixelColor(menu.width()-1,y).alpha()==0);
        CHECK(shown.pixelColor(1,y).alpha()==255);
        const auto trailing=QStyle::visualRect(direction,item.rect,
            QRect(menu.width()/2,row.top(),menu.width()/2-1,row.height()));
        CHECK(shown.copy(trailing)!=plain.copy(trailing));
    }
    CHECK(!QFileInfo(QDir(config).filePath("kdeglobals")).exists());
    std::fprintf(stderr,"DESKTOP_UI INITIALIZER PASS active native style clone, native palette/font, live tooltip palette, scale %.0f\n",scale);
    return 0;
}
#undef CHECK
