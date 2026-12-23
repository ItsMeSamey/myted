#include "../src/icon_theme.hpp"
#include <cstdio>

static bool writeFile(const QString &path,const QByteArray &bytes){
    QSaveFile file(path);
    return file.open(QIODevice::WriteOnly)&&file.write(bytes)==bytes.size()&&file.commit();
}
static bool writeTheme(const QString &root,const QString &name,const QColor &color){
    const auto dir=QDir(root).filePath("icons/"+name);
    if(!QDir().mkpath(dir+"/16/actions"))return false;
    if(!writeFile(dir+"/index.theme","[Icon Theme]\nName="+name.toUtf8()+"\nComment=Private test icon theme\nDirectories=16/actions\n[16/actions]\nSize=16\nContext=Actions\nType=Fixed\n"))return false;
    QImage glyph(16,16,QImage::Format_ARGB32_Premultiplied);glyph.fill(color);
    return glyph.save(dir+"/16/actions/edit-copy.png");
}
int main(int argc,char **argv){
    // Test-only config: never read or write the user's actual theme settings.
    QTemporaryDir root;if(!root.isValid())return 1;
    const auto config=root.filePath("config"),system=root.filePath("system"),data=root.filePath("data");
    for(const auto &dir:{config,system,data})if(!QDir().mkpath(dir))return 2;
    qputenv("XDG_CONFIG_HOME",config.toUtf8());
    qputenv("XDG_CONFIG_DIRS",system.toUtf8());
    qputenv("XDG_DATA_HOME",data.toUtf8());
    const QString a="myted-private-theme-a",b="myted-private-theme-b";
    const QColor blue(11,22,211),green(22,211,11);
    const auto file=QDir(config).filePath("kdeglobals");
    auto set=[&](const QString &theme){return writeFile(file,"[Icons]\nTheme="+theme.toUtf8()+"\n");};
    QApplication app(argc,argv);
    if(!writeTheme(data,a,blue)||!writeTheme(data,b,green)||!set(a))return 3;
    const auto native=QIcon::themeName();const auto palette=app.palette();
    IconThemeFollower follower;
    auto wait=[&](const QString &theme){
        QDeadlineTimer deadline(2000);
        while(QIcon::themeName()!=theme&&!deadline.hasExpired()){
            QApplication::processEvents(QEventLoop::AllEvents,10);
            QThread::msleep(5);
        }
        return QIcon::themeName()==theme&&app.palette()==palette;
    };
    auto pixel=[&](){
        return QIcon::fromTheme("edit-copy").pixmap(16,16).toImage().pixelColor(8,8);
    };
    if(!wait(a)||pixel().rgba()!=blue.rgba())return 4;
    const auto roots=QIcon::themeSearchPaths();
    if(!set(b)||!wait(b)||pixel().rgba()!=green.rgba()){auto icon=QIcon::fromTheme("edit-copy");auto px=icon.pixmap(16,16);QImage raw(QDir(data).filePath("icons/"+b+"/16/actions/edit-copy.png"));fprintf(stderr,"theme=%s wanted=%s pixel=%s expected=%s palette=%d icon=%s pix=%dx%d raw=%s paths=%s\n",qPrintable(QIcon::themeName()),qPrintable(b),qPrintable(pixel().name()),qPrintable(green.name()),int(app.palette()==palette),qPrintable(icon.name()),px.width(),px.height(),qPrintable(raw.pixelColor(8,8).name()),qPrintable(QIcon::themeSearchPaths().join(":")));return 5;}
    if(!set("../invalid")||!wait(native)||QIcon::themeSearchPaths()!=roots)return 6;
    if(!QFile::remove(file)||!wait(native)||QIcon::themeSearchPaths()!=roots)return 7;
    QApplication::processEvents();
    if(!set(a)||!wait(a)||pixel().rgba()!=blue.rgba())return 8;
    if(!QFile::remove(file)||!wait(native)||QIcon::themeSearchPaths()!=roots)return 9;
    fprintf(stderr,"ICON_THEME PASS native fallback, atomic explicit changes, deletion/recreation, pixel, palette and search roots equality\n");
    return 0;
}
