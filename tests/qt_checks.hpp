#pragma once
#include <sys/stat.h>
#include <malloc.h>
#include <cstring>
#include <QCryptographicHash>
#include <QTemporaryDir>
#include <QFile>
#include <QScopeGuard>
// Compiled into the same binary as the desktop application. Tests are only
// entered via explicit MYTED_* switches in an isolated state directory.
class QtChecks final : public Window {
public:
    bool nativeFileDropSmoke(){
        if(qEnvironmentVariable("MYTED_PRIVATE_NATIVE_DROP")!="1"||
           !QGuiApplication::platformName().startsWith("wayland")||
           !qEnvironmentVariableIsSet("WAYLAND_DISPLAY")||QFileInfo::exists("/home/a"))return false;
        QTemporaryDir directory;
        if(!directory.isValid())return false;
        const auto first=directory.filePath("native file.txt"),second=directory.filePath("native\nline.txt");
        const QStringList expected{first,second};
        for(const auto &path:expected){
            QFile file(path);
            if(!file.open(QIODevice::WriteOnly)||file.write("native fixture\n")!=15)return false;
        }
        resize(800,500);show();
        QApplication::processEvents();
        const auto before=docs.size();
        const QPointer<Editor> origin=current().editor;
        if(!origin||!origin->fileDrop)return false;
        origin->setFocus();
        const auto initial=origin->toPlainText();
        unsigned calls=0,accepted=0;
        const auto actual=origin->fileDrop;
        origin->fileDrop=[&](const QStringList &paths){
            ++calls;
            if(paths!=expected)return false;
            const bool ok=actual(paths);
            if(ok)++accepted;
            return ok;
        };
        auto restore=qScopeGuard([&]{if(origin)origin->fileDrop=actual;});
        // The other private Wayland client supplies these exact raw URI
        // bytes and initiates the compositor seat drag. No synthetic Qt
        // events, clipboard or file picker are used in this branch.
        const auto wire=QUrl::fromLocalFile(first).toEncoded()+"\r\n"+QUrl::fromLocalFile(second).toEncoded()+"\r\n";
        fprintf(stderr,"MYTED_NATIVE_FILE_DROP_READY %s\n",wire.toHex().constData());fflush(stderr);
        QElapsedTimer timer;timer.start();
        while(timer.elapsed()<15000 && calls==0){
            QApplication::processEvents();QThread::msleep(5);
        }
        if(calls!=1||accepted!=1||!origin||origin->retired()||origin->toPlainText()!=initial||
           docs.size()!=before+2)return false;
        bool foundFirst=false,foundSecond=false;
        for(const auto &doc:docs){
            if(doc.path==first)foundFirst=doc.editor->toPlainText()=="native fixture\n";
            if(doc.path==second)foundSecond=doc.editor->toPlainText()=="native fixture\n";
        }
        if(!foundFirst||!foundSecond)return false;
        for(const auto &path:expected){
            QFile file(path);
            if(!file.open(QIODevice::ReadOnly)||file.readAll()!="native fixture\n")return false;
        }
        fprintf(stderr,"MYTED_NATIVE_FILE_DROP_COPY_PASS\n");
        return true;
    }

    bool fileDropCopySmoke(){
        // Native Qt Wayland URI offers return a QByteArray from
        // QWaylandMimeData::retrieveData_sys. Base QMimeData::setData
        // instead canonicalizes URI-list into QUrls before retrieval.
        // Exercise the real raw format boundary, never a fake normalized
        // invalid URI that the native recipient could not actually see.
        class RawUriMime final:public QMimeData{
            QByteArray wire_;
        public:
            explicit RawUriMime(QByteArray wire):wire_(std::move(wire)){}
            QStringList formats()const override{
                auto formats=QMimeData::formats();
                if(!formats.contains(QStringLiteral("text/uri-list")))formats.prepend(QStringLiteral("text/uri-list"));
                return formats;
            }
        protected:
            QVariant retrieveData(const QString &format,QMetaType type)const override{
                if(format==QStringLiteral("text/uri-list"))return wire_;
                return QMimeData::retrieveData(format,type);
            }
        };
        QTemporaryDir directory;
        if(!directory.isValid())return false;
        const auto first=directory.filePath("a file.txt"),second=directory.filePath("b\nline.txt");
        for(const auto &path:{first,second}){
            QFile file(path);if(!file.open(QIODevice::WriteOnly)||file.write("fixture\n")!=8)return false;
        }
        QMimeData valid;valid.setUrls({QUrl::fromLocalFile(first),QUrl::fromLocalFile(second)});
        QMimeData invalid;invalid.setUrls({QUrl::fromLocalFile(first),QUrl::fromLocalFile(directory.path())});
        QMimeData remote;remote.setUrls({QUrl(QStringLiteral("https://example.invalid/"))});
        const auto both=Qt::CopyAction|Qt::MoveAction;
        auto copyAccepted=[](const QDropEvent &event){return event.isAccepted()&&event.dropAction()==Qt::CopyAction;};
        // Actual editor viewport overrides, with a synthetic callback
        // that records exactly what was routed and never touches a clipboard.
        Editor editor;editor.resize(500,200);editor.show();
        QApplication::processEvents();
        int received=0;QStringList delivered;bool admit=true;
        editor.fileDrop=[&](const QStringList &paths){++received;delivered=paths;return admit;};
        const QPoint point(10,10);
        auto offer=[&](QMimeData &mime,Qt::DropActions actions){
            QDragEnterEvent enter(point,actions,&mime,Qt::LeftButton,Qt::ShiftModifier);
            QApplication::sendEvent(editor.viewport(),&enter);
            return enter.isAccepted()&&enter.dropAction()==Qt::CopyAction;
        };
        auto drop=[&](QMimeData &mime,Qt::DropActions actions){
            QDropEvent event(point,actions,&mime,Qt::LeftButton,Qt::ShiftModifier);
            QApplication::sendEvent(editor.viewport(),&event);
            return copyAccepted(event);
        };
        if(offer(valid,Qt::MoveAction)||drop(valid,Qt::MoveAction)||received)return false;
        if(offer(invalid,both)||offer(remote,both)||received)return false;
        for(const auto bad:QList<QByteArray>{"file://remote/tmp/x","file://@localhost/tmp/x",
               "file://user:pass@localhost:9/tmp/x","file://localhost:123/tmp/x",
               "file://localhost:/tmp/x","file:///tmp/%FF","file:///tmp/%GG","file:///tmp/%00",
               "file:///tmp/x?ignored=1","file:///tmp/x#ignored","file:relative"}){
            const auto wire=QUrl::fromLocalFile(first).toEncoded()+"\r\n"+bad+"\r\n";
            RawUriMime malformed(wire);
            malformed.setText("ordinary text must not be inserted");
            if(malformed.data("text/uri-list")!=wire||offer(malformed,both)||drop(malformed,both)||
               received||!editor.toPlainText().isEmpty())return false;
        }
        auto localhostUri=QUrl::fromLocalFile(first).toEncoded();
        localhostUri.replace("file:///","file://LOCALHOST/");
        const auto wire=localhostUri+"\r\n";
        RawUriMime localhost(wire);
        if(localhost.data("text/uri-list")!=wire||!offer(localhost,both))return false;
        QDropEvent localhostDrop(point,both,&localhost,Qt::LeftButton,Qt::ShiftModifier);
        if(ted_file_drop::paths(localhostDrop,true)!=QStringList{first})return false;
        if(!offer(valid,both))return false;
        QDragMoveEvent move(point,both,&valid,Qt::LeftButton,Qt::ShiftModifier);
        QApplication::sendEvent(editor.viewport(),&move);
        if(!copyAccepted(move)||!drop(valid,both)||received!=1||delivered!=QStringList{first,second})return false;
        admit=false;
        if(!offer(valid,both)||drop(valid,both)||received!=2)return false;
        // The source can change between drag enter and drop. A mixed
        // invalid file-list is never dispatched partially.
        admit=true;
        if(!offer(valid,both))return false;
        valid.setUrls({QUrl::fromLocalFile(first),QUrl::fromLocalFile(directory.filePath("missing"))});
        if(drop(valid,both)||received!=2)return false;
        valid.setUrls({QUrl::fromLocalFile(first),QUrl::fromLocalFile(second)});
        editor.retire();
        if(offer(valid,both)||drop(valid,both)||received!=2)return false;

        // Window path opens real disposable files without changing them,
        // and refuses Move even when the source provides no Copy option.
        const auto count=docs.size();
        QDragEnterEvent windowMove(point,Qt::MoveAction,&valid,Qt::LeftButton,Qt::ShiftModifier);
        dragEnterEvent(&windowMove);
        QDropEvent refused(point,Qt::MoveAction,&valid,Qt::LeftButton,Qt::ShiftModifier);
        dropEvent(&refused);
        if(windowMove.isAccepted()||refused.isAccepted()||docs.size()!=count)return false;
        QDropEvent invalidWindow(point,both,&invalid,Qt::LeftButton,Qt::ShiftModifier);
        dropEvent(&invalidWindow);
        if(invalidWindow.isAccepted()||docs.size()!=count)return false;
        QDragEnterEvent windowEnter(point,both,&valid,Qt::LeftButton,Qt::ShiftModifier);
        dragEnterEvent(&windowEnter);
        QDragMoveEvent windowHover(point,both,&valid,Qt::LeftButton,Qt::ShiftModifier);
        dragMoveEvent(&windowHover);
        QDropEvent windowDrop(point,both,&valid,Qt::LeftButton,Qt::ShiftModifier);
        dropEvent(&windowDrop);
        if(!copyAccepted(windowEnter)||!copyAccepted(windowHover)||!copyAccepted(windowDrop))return false;
        bool foundFirst=false,foundSecond=false;
        for(const auto &doc:docs){foundFirst|=doc.path==first;foundSecond|=doc.path==second;}
        if(!foundFirst||!foundSecond)return false;
        for(const auto &path:{first,second}){QFile file(path);if(!file.open(QIODevice::ReadOnly)||file.readAll()!="fixture\n")return false;}
        // A failed initial pager read must not register an empty document
        // that a later open would focus as a false success.
        const auto beforePage=docs.size();
        const QPointer<Editor> previous=current().editor;
        const auto missingPage=directory.filePath("unavailable-page.txt");
        if(openLarge(missingPage)||docs.size()!=beforePage||current().editor!=previous)return false;
        if(restoreDocument(QJsonObject{{"large",true},{"path",missingPage},{"dirty",false}})||
           docs.size()!=beforePage||current().editor!=previous)return false;
        {QFile file(missingPage);if(!file.open(QIODevice::WriteOnly)||file.write("now readable")!=12)return false;}
        if(!openPath(missingPage)||current().path!=missingPage||current().editor->toPlainText()!="now readable")return false;
        const auto lostPage=directory.filePath("missing-dirty");
        if(!restoreDocument(QJsonObject{{"large",true},{"path",lostPage},{"dirty",true},
                 {"name","recover"},{"text","unsaved page"}})||!current().path.isEmpty()||
           current().editor->toPlainText()!="unsaved page"||!current().editor->document()->isModified())return false;
        // Ordinary text-only drag still follows native QPlainTextEdit.
        Editor text;text.resize(500,200);text.show();text.setPlainText("abc");
        auto cursor=text.textCursor();cursor.movePosition(QTextCursor::End);text.setTextCursor(cursor);
        QApplication::processEvents();
        QMimeData words;words.setText("def");
        const auto at=text.cursorRect().center();
        QDragEnterEvent textEnter(at,Qt::CopyAction,&words,Qt::LeftButton,Qt::NoModifier);
        QApplication::sendEvent(text.viewport(),&textEnter);
        QDropEvent textDrop(at,Qt::CopyAction,&words,Qt::LeftButton,Qt::NoModifier);
        QApplication::sendEvent(text.viewport(),&textDrop);
        if(!textEnter.isAccepted()||!textDrop.isAccepted()||text.toPlainText()!="abcdef")return false;
        fprintf(stderr,"MYTED_FILE_DROP_COPY_PASS\n");
        return true;
    }

    bool physicalDeleteSmoke(){
        Editor e;e.resize(600,240);e.highlight->overrideLanguage="Plain Text";e.show();QApplication::processEvents();
        auto reset=[&](const QString &s,QList<Selection> cursors){e.setPlainText(s);e.selectMatches(std::move(cursors));};
        auto key=[&](int k,Qt::KeyboardModifiers mods,const QString &text){
            QKeyEvent event(QEvent::KeyPress,k,mods,text);QApplication::sendEvent(&e,&event);
        };
        auto same=[&](const QString &expected,int pos,const char *why){
            if(e.toPlainText()==expected&&e.textCursor().position()==pos&&e.toPlainText().isValidUtf16())return true;
            fprintf(stderr,"PHYSICAL_DELETE FAIL %s text=%s pos=%d\n",why,e.toPlainText().toUtf8().toHex().constData(),e.textCursor().position());return false;
        };
        const QString del(QChar(0x7f)),back(QChar(8));
        reset("abc",{{1,1}});key(Qt::Key_Delete,Qt::NoModifier,del);
        if(!same("ac",1,"native DEL payload"))return false;
        e.undo();if(!same("abc",1,"undo DEL"))return false;
        key(Qt::Key_Delete,Qt::KeypadModifier,del);if(!same("ac",1,"keypad DEL"))return false;
        reset("abc",{{1,1}});key(Qt::Key_Backspace,Qt::NoModifier,back);if(!same("bc",0,"backspace"))return false;
        reset("abc",{{1,1}});key(Qt::Key_Delete,Qt::NoModifier,{});if(!same("ac",1,"empty Delete payload"))return false;
        reset("one two",{{0,0}});key(Qt::Key_Delete,Qt::ControlModifier,del);if(!same("two",0,"word Delete"))return false;
        reset("one two",{{7,7}});key(Qt::Key_Backspace,Qt::ControlModifier,back);if(!same("one ",4,"word Backspace"))return false;
        reset("a\nb",{{1,1}});key(Qt::Key_Delete,Qt::NoModifier,del);if(!same("ab",1,"join line"))return false;
        reset("abc",{{3,1}});key(Qt::Key_Delete,Qt::NoModifier,del);if(!same("a",1,"selected Delete"))return false;
        reset("abcd",{{0,0},{2,2}});key(Qt::Key_Delete,Qt::NoModifier,del);
        if(!same("bd",0,"multiple carets")||e.extra.size()!=1||e.extra[0].pos!=1)return false;
        for(const QString g:{QStringLiteral("😀"),QStringLiteral("e\u0301"),QStringLiteral("👩🏽‍💻")}){
            reset(g+"x",{{0,0}});key(Qt::Key_Delete,Qt::NoModifier,del);if(!same("x",0,"whole grapheme forward"))return false;
            reset(g+"x",{{int(g.size()),int(g.size())}});key(Qt::Key_Backspace,Qt::NoModifier,back);
            if(!same("x",0,"whole grapheme backward"))return false;
        }
        reset("x",{{1,1}});const auto nodes=e.historyJson()["nodes"].toArray().size();
        key(Qt::Key_Delete,Qt::NoModifier,del);if(!same("x",1,"EOF")||e.historyJson()["nodes"].toArray().size()!=nodes)return false;
        for(const QString bad:{del,QString(QChar(0x85)),QStringLiteral("a")+del,QString(QChar(0xd800))}){
            reset("ab",{{1,1}});key(Qt::Key_A,Qt::NoModifier,bad);if(!same("ab",1,"invalid physical text"))return false;
            reset("ab",{{0,0},{2,2}});key(Qt::Key_A,Qt::GroupSwitchModifier,bad);if(!same("ab",0,"invalid AltGr text"))return false;
        }
        reset("",{{0,0}});const auto unicode=QStringLiteral("😀e\u0301\u200d");
        key(Qt::Key_unknown,Qt::NoModifier,unicode);if(!same(unicode,int(unicode.size()),"valid Unicode text"))return false;
        reset("ab",{{0,0},{2,2}});key(Qt::Key_E,Qt::GroupSwitchModifier,QStringLiteral("€"));
        if(!same(QStringLiteral("€ab€"),1,"AltGr multi insert"))return false;
        reset("",{{0,0}});QInputMethodEvent ime;ime.setCommitString(unicode);QApplication::sendEvent(&e,&ime);
        if(!same(unicode,int(unicode.size()),"IME commit"))return false;
        reset("abc",{{1,1}});e.setReadOnly(true);key(Qt::Key_Delete,Qt::NoModifier,del);
        if(!same("abc",1,"read-only Delete"))return false;
        e.setReadOnly(false);key(Qt::Key_Delete,Qt::NoModifier,del);if(!same("ac",1,"editable Delete"))return false;
        // Exercise the real mapped Pager/History with a tiny private file;
        // no 33-MiB fixture is needed to force the direct paged-open route.
        QTemporaryFile mapped;
        if(!mapped.open()||mapped.write("abc\n")!=4||!mapped.flush()||!openLarge(mapped.fileName()))return false;
        auto &d=current();auto *page=d.editor;
        if(!d.largeSize||!page->isReadOnly()||page->toPlainText()!="abc\n")return false;
        page->selectMatches({{1,1}});
        QKeyEvent locked(QEvent::KeyPress,Qt::Key_Delete,Qt::NoModifier,del);
        QApplication::sendEvent(page,&locked);
        if(page->toPlainText()!="abc\n"||!enablePageEdit(d))return false;
        QKeyEvent unlocked(QEvent::KeyPress,Qt::Key_Delete,Qt::NoModifier,del);
        QApplication::sendEvent(page,&unlocked);
        if(page->toPlainText()!="ac\n"||page->textCursor().position()!=1||!mapped.seek(0)||mapped.readAll()!="abc\n")return false;
        fprintf(stderr,"PHYSICAL_DELETE PASS native-payload, keypad, word/selection, grapheme, UTF16 text/IME and mapped page\n");return true;
    }
    bool nativeDeleteSmoke(){
        if(qEnvironmentVariable("MYTED_PRIVATE_NATIVE_DELETE")!="1"||
           !QGuiApplication::platformName().startsWith("wayland")||
           !qEnvironmentVariableIsSet("WAYLAND_DISPLAY")||QFileInfo::exists("/home/a"))return false;
        class NativeEditor final:public Editor{
        public:
            unsigned deletes=0;QString payload;
        protected:
            void keyPressEvent(QKeyEvent *e)override{
                if(e->key()==Qt::Key_Delete){++deletes;payload=e->text();}
                Editor::keyPressEvent(e);
            }
        } e;
        e.resize(600,240);e.highlight->overrideLanguage="Plain Text";e.setPlainText("abc");e.selectMatches({{1,1}});
        e.show();e.setFocus();QApplication::processEvents();
        fprintf(stderr,"MYTED_NATIVE_DELETE_READY\n");fflush(stderr);
        QElapsedTimer timer;timer.start();
        while(timer.elapsed()<15000&&e.deletes==0){QApplication::processEvents();QThread::msleep(5);}
        if(e.deletes!=1||e.toPlainText()!="ac"||e.textCursor().position()!=1)return false;
        fprintf(stderr,"MYTED_NATIVE_DELETE_PASS payload=%s\n",e.payload.toUtf8().toHex().constData());return true;
    }
    bool pairedDelimiterSmoke() {
        Editor e;e.resize(600,240);e.highlight->overrideLanguage="Plain Text";
        e.show();QApplication::processEvents();
        auto reset=[&](const QString &text,QList<Selection> ranges){
            e.setPlainText(text);e.selectMatches(std::move(ranges));
        };
        auto key=[&](QChar ch){
            QKeyEvent event(QEvent::KeyPress,int(ch.unicode()),Qt::NoModifier,QString(ch));
            QApplication::sendEvent(&e,&event);
        };
        auto erase=[&]{
            QKeyEvent event(QEvent::KeyPress,Qt::Key_Backspace,Qt::NoModifier);
            QApplication::sendEvent(&e,&event);
        };
        auto same=[&](const QString &text,const QList<Selection> &ranges,const char *why){
            const auto c=e.textCursor();
            bool valid=e.toPlainText()==text&&!ranges.isEmpty()&&
                       c.anchor()==ranges[0].anchor&&c.position()==ranges[0].pos&&
                       e.extra.size()+1==ranges.size();
            for(qsizetype i=1;valid&&i<ranges.size();++i)
                valid=e.extra[i-1].anchor==ranges[i].anchor&&e.extra[i-1].pos==ranges[i].pos;
            if(!valid)fprintf(stderr,"PAIRED_DELIMITER FAIL %s actual=%s primary=%d:%d extras=%lld\n",why,
                e.toPlainText().toUtf8().constData(),c.anchor(),c.position(),(long long)e.extra.size());
            return valid;
        };
        for(const QString pair:{QStringLiteral("()"),QStringLiteral("[]"),QStringLiteral("{}"),
                                QStringLiteral("\"\""),QStringLiteral("''")}){
            reset("",{{0,0}});key(pair[0]);
            if(!same(pair,{{1,1}},"auto mate"))return false;
            const auto before=e.historyJson()["nodes"].toArray().size();
            key(pair[1]);if(!same(pair,{{2,2}},"skip existing mate")||
                e.historyJson()["nodes"].toArray().size()!=before)return false;
            e.undo();if(!same("",{{0,0}},"skip does not add undo revision"))return false;
            e.redo();if(!same(pair,{{2,2}},"redo exact skipped caret"))return false;
            reset("",{{0,0}});key(pair[0]);erase();
            if(!same("",{{0,0}},"empty pair backspace"))return false;
            e.undo();if(!same(pair,{{1,1}},"paired erase original caret undo"))return false;
        }
        reset("word",{{2,2}});key('(');
        if(!same("wo(rd",{{3,3}},"before word literal bracket"))return false;
        reset("dont",{{3,3}});key('\'');
        if(!same("don't",{{4,4}},"apostrophe literal"))return false;
        reset("word",{{4,4}});key('"');
        if(!same("word\"",{{5,5}},"quote after word literal"))return false;
        reset("\\",{{1,1}});key('"');
        if(!same("\\\"",{{2,2}},"escaped quote literal"))return false;
        reset("\\\\",{{2,2}});key('"');
        if(!same("\\\\\"\"",{{3,3}},"even escape permits pair"))return false;
        reset("a)",{{1,1}});key(')');
        if(!same("a)",{{2,2}},"existing bracket skip"))return false;
        reset("a",{{1,1}});key(')');
        if(!same("a)",{{2,2}},"unmatched closing literal"))return false;
        const auto unicode=QStringLiteral("😀\nabc");
        reset(unicode,{{int(unicode.size()),0}});key('{');
        if(!same("{"+unicode+"}",{{int(unicode.size()+1),1}},"reversed multiline Unicode wrap"))return false;
        e.undo();if(!same(unicode,{{int(unicode.size()),0}},"wrap undo direction"))return false;
        e.redo();if(!same("{"+unicode+"}",{{int(unicode.size()+1),1}},"wrap redo direction"))return false;
        reset("ab cd",{{5,3},{0,2}});key('[');
        if(!same("[ab] [cd]",{{8,6},{1,3}},"unsorted primary and secondary wrap"))return false;
        reset(") x ",{{0,0},{4,4}});key(')');
        if(!same(") x )",{{1,1},{5,5}},"mixed skip and literal"))return false;
        reset("x ",{{2,2},{0,0}});key('(');
        if(!same("(x ()",{{4,4},{1,1}},"mixed pair and literal"))return false;
        reset(QStringLiteral("() e\u0301"),{{1,1},{5,5}});erase();
        if(!same(" ",{{0,0},{1,1}},"mixed paired and grapheme erase"))return false;
        e.undo();if(!same(QStringLiteral("() e\u0301"),{{1,1},{5,5}},"mixed erase original cursor undo"))return false;
        reset(QStringLiteral("é"),{{1,1}});key('(');
        if(!same(QStringLiteral("é()"),{{2,2}},"auto mate after Unicode"))return false;
        erase();
        if(!same(QStringLiteral("é"),{{1,1}},"erase pair after Unicode"))return false;
        e.undo();if(!same(QStringLiteral("é()"),{{2,2}},"Unicode pair undo"))return false;
        e.redo();if(!same(QStringLiteral("é"),{{1,1}},"Unicode pair redo"))return false;
        reset(QStringLiteral("😀[]界 ''😀"),{{7,7},{3,3}});erase();
        if(!same(QStringLiteral("😀界 😀"),{{4,4},{2,2}},"pairs beside Unicode scalars"))return false;
        reset(QStringLiteral("()\u0301"),{{1,1}});erase();
        if(!same(QStringLiteral(")\u0301"),{{0,0}},"preserve marked closer"))return false;
        reset(QStringLiteral("\u0600()"),{{2,2}});erase();
        if(!same(")",{{0,0}},"Unicode Prepend with opener deletes complete grapheme only"))return false;
        reset(QStringLiteral("()\u200d"),{{1,1}});erase();
        if(!same(QStringLiteral(")\u200d"),{{0,0}},"adjacent ZWJ keeps closing grapheme intact"))return false;
        reset(QStringLiteral("Ae\u0301"),{{3,3}});erase();
        if(!same("A",{{1,1}},"ordinary grapheme deletion"))return false;
        e.undo();if(!same(QStringLiteral("Ae\u0301"),{{3,3}},"ordinary erase restores original caret"))return false;
        reset("abc",{{0,3}});key('"');
        if(!same("\"abc\"",{{1,4}},"double quote wrap reselects content"))return false;
        reset("abc",{{3,0}});key('\'');
        if(!same("'abc'",{{4,1}},"single quote wrap retains direction"))return false;
        reset("abc",{{0,2},{1,3}});key('(');
        if(!same("(abc)",{{1,4}},"overlapping selections wrap once"))return false;
        reset("",{{0,0}});e.insertAll("(",true);
        if(!same("(",{{1,1}},"literal paste path"))return false;
        reset("",{{0,0}});QInputMethodEvent ime;ime.setCommitString("[");
        QApplication::sendEvent(&e,&ime);
        if(!same("[",{{1,1}},"IME commit is literal"))return false;
        reset("",{{0,0}});e.setReadOnly(true);key('{');erase();e.setReadOnly(false);
        if(!same("",{{0,0}},"read-only unchanged"))return false;
        fprintf(stderr,"PAIRED_DELIMITER PASS five pairs, skip, literal contexts, selection wrap, Unicode, multicursor, undo, paste/IME, read-only\n");
        return true;
    }
    bool smartReturnSmoke() {
        Editor e;e.resize(600,240);e.highlight->overrideLanguage="Plain Text";
        e.show();QApplication::processEvents();
        auto reset=[&](const QString &text,QList<Selection> ranges){
            e.setPlainText(text);e.selectMatches(std::move(ranges));
        };
        auto enter=[&](bool keypad=false){
            QKeyEvent event(QEvent::KeyPress,keypad?Qt::Key_Enter:Qt::Key_Return,
                            keypad?Qt::KeypadModifier:Qt::NoModifier,QStringLiteral("\r"));
            QApplication::sendEvent(&e,&event);
        };
        auto same=[&](const QString &text,int primary,const QList<int> &extra,const char *stage){
            const auto c=e.textCursor();
            bool ok=e.toPlainText()==text&&c.anchor()==primary&&c.position()==primary&&e.extra.size()==extra.size();
            for(qsizetype i=0;ok&&i<extra.size();++i)ok=e.extra[i].anchor==extra[i]&&e.extra[i].pos==extra[i];
            if(!ok)fprintf(stderr,"SMART_RETURN FAIL %s actual=%s primary=%d:%d extras=%lld\n",stage,
                e.toPlainText().toUtf8().constData(),c.anchor(),c.position(),(long long)e.extra.size());
            return ok;
        };
        reset("\t[]",{{2,2}});enter(true);
        if(!same("\t[\n\t\t\n\t]",5,{},"keypad pair indent"))return false;
        e.undo();if(!same("\t[]",2,{},"keypad undo original caret"))return false;
        e.redo();if(!same("\t[\n\t\t\n\t]",5,{},"keypad redo middle caret"))return false;
        reset("    word",{{8,8}});enter();
        if(!same("    word\n    ",13,{},"ordinary space indentation"))return false;
        reset("    {}\n\t[]",{{9,9},{5,5}});enter();
        if(!same("    {\n        \n    }\n\t[\n\t\t\n\t]",26,{14},"different indent/caret per cursor"))return false;
        e.undo();if(!same("    {}\n\t[]",9,{5},"multi undo original cursors"))return false;
        reset("    {}",{{5,6}});enter();
        if(!same("    {\n    ",10,{},"selection replacement is not pair expansion"))return false;
        reset("\t[]",{{2,2}});e.insertAll("\n",true);
        if(!same("\t[\n]",3,{},"literal paste newline"))return false;
        reset("\t[]",{{2,2}});e.setReadOnly(true);enter();enter(true);e.setReadOnly(false);
        if(!same("\t[]",2,{},"read-only unchanged"))return false;
        fprintf(stderr,"SMART_RETURN PASS keypad, indent, distinct cursors, selection, undo/redo, literal paste, read-only\n");
        return true;
    }
    bool repeatedSelectionSmoke() {
        Editor e;e.resize(600,240);e.highlight->overrideLanguage="Plain Text";
        e.show();QApplication::processEvents();
        auto reset=[&](const QString &text,QList<Selection> ranges){
            e.setPlainText(text);e.selectMatches(std::move(ranges));
        };
        auto chord=[&](int key){
            QKeyEvent event(QEvent::KeyPress,key,Qt::ControlModifier);
            QApplication::sendEvent(&e,&event);
        };
        auto same=[&](const QString &text,const QList<Selection> &ranges,const char *stage){
            const auto c=e.textCursor();
            bool ok=e.toPlainText()==text&&!ranges.isEmpty()&&c.anchor()==ranges[0].anchor&&c.position()==ranges[0].pos
                 && e.extra.size()==ranges.size()-1;
            for(qsizetype i=0;ok&&i<e.extra.size();++i)
                ok=e.extra[i].anchor==ranges[i+1].anchor&&e.extra[i].pos==ranges[i+1].pos;
            if(!ok)fprintf(stderr,"REPEAT_SELECTION FAIL %s primary=%d:%d extras=%lld\n",stage,c.anchor(),c.position(),(long long)e.extra.size());
            return ok;
        };
        reset("one two one",{{1,1}});chord(Qt::Key_D);
        if(!same("one two one",{{0,3}},"first word only"))return false;
        chord(Qt::Key_D);if(!same("one two one",{{0,3},{8,11}},"next occurrence"))return false;
        reset("aaaa",{{0,2}});chord(Qt::Key_D);
        if(!same("aaaa",{{0,2},{2,4}},"adjacent allowed"))return false;
        chord(Qt::Key_D);if(!same("aaaa",{{0,2},{2,4}},"wrapped overlap rejected"))return false;
        reset(QStringLiteral("😀😀😀"),{{4,2}});chord(Qt::Key_D);chord(Qt::Key_D);
        if(!same(QStringLiteral("😀😀😀"),{{4,2},{4,6},{0,2}},"UTF16 reversed and wrapped"))return false;
        reset("one\ntwo\nthree",{{1,1}});chord(Qt::Key_L);
        if(!same("one\ntwo\nthree",{{0,4}},"first logical line"))return false;
        chord(Qt::Key_L);if(!same("one\ntwo\nthree",{{0,8}},"repeat extends next line"))return false;
        chord(Qt::Key_L);chord(Qt::Key_L);
        if(!same("one\ntwo\nthree",{{0,13}},"EOF stops"))return false;
        reset("one\ntwo\nthree",{{5,5}});auto clip=e.clipboardData(false);
        if(!clip||clip->text()!="two\n"||clip->data(Editor::linewiseMime)!="1")return false;
        fprintf(stderr,"REPEAT_SELECTION PASS first word, adjacent, overlap rejection, UTF16 wrap, repeated logical line, unchanged line clipboard\n");
        return true;
    }
    bool menuNavigationSmoke() {
        if(!activateForInput())return false;
        add({},QStringLiteral("first line\nsecond line"),QStringLiteral("Menu alpha"));
        add({},QStringLiteral("third line\nfourth line"),QStringLiteral("Menu beta"));
        auto *last=current().editor;
        auto chord=[](QWidget *target,int key,Qt::KeyboardModifiers mods){
            QKeyEvent press(QEvent::KeyPress,key,mods);
            QApplication::sendEvent(target,&press);
            QKeyEvent release(QEvent::KeyRelease,key,mods);
            QApplication::sendEvent(target,&release);
            QApplication::processEvents();
        };
        auto fail=[](const char *why){fprintf(stderr,"MENU_NAV FAIL %s\n",why);return false;};
        if(menuBar()->isVisible())return fail("Alt menu initially hidden");
        QKeyEvent altPress(QEvent::KeyPress,Qt::Key_Alt,Qt::AltModifier),altRelease(QEvent::KeyRelease,Qt::Key_Alt,Qt::NoModifier);
        QApplication::sendEvent(last,&altPress);QApplication::sendEvent(last,&altRelease);
        if(!menuBar()->isVisible())return fail("Alt reveal");
        QStringList groups,all;QSet<QString> hiddenFromMain{"Go to byte offset...","Edit current page","Next page","Previous page","Next buffer","Previous buffer"};
        auto walk=[&](auto &&self,QMenu *m)->bool{
            for(auto *a:m->actions()){
                if(a->isSeparator())continue;
                if(a->menu()){if(!self(self,a->menu()))return false;continue;}
                if(hiddenFromMain.contains(a->text())||all.contains(a->text()))return false;
                all.append(a->text());
            }
            return true;
        };
        for(auto *group:menuBar()->actions()){
            auto name=group->text();name.remove('&');groups.append(name);
            if(!group->menu()||!walk(walk,group->menu()))return fail("duplicate or context-only command in generic menu");
            int visible=0;
            for(auto *a:group->menu()->actions())if(!a->isSeparator()){
                ++visible;
                if(QStringList{"Add cursor above","Add cursor below","Indent","Unindent"}.contains(a->text()))
                    return fail("specialized command in generic group");
            }
            if(visible>9)return fail("overfull generic menu");
        }
        if(groups!=QStringList{"File","Edit","Selection","Search","View"}||!all.contains("Go to line...")||!all.contains("Edit history")||!all.contains("Document info"))return fail("expected concise groups");
        if(pageEditAction->isEnabled()||pageNextAction->isEnabled()||pagePreviousAction->isEnabled()||pageOffsetAction->isEnabled())return fail("ordinary document mapped shortcuts enabled");
        QApplication::sendEvent(last,&altPress);QApplication::sendEvent(last,&altRelease);
        if(menuBar()->isVisible())return fail("Alt hide");
        const int n=docs.size();
        if(stack->currentIndex()!=n-1)return fail("last buffer setup");
        chord(last,Qt::Key_Tab,Qt::ControlModifier);
        if(stack->currentIndex()!=0||tabs->currentIndex()!=0)return fail("forward wrap");
        QCoreApplication::postEvent(last,new QKeyEvent(QEvent::KeyPress,Qt::Key_Tab,Qt::ControlModifier));
        QCoreApplication::sendPostedEvents(last,QEvent::KeyPress);
        if(stack->currentIndex()!=0)return fail("queued key from hidden buffer cycled active buffer");
        chord(current().editor,Qt::Key_Backtab,Qt::ControlModifier|Qt::ShiftModifier);
        if(stack->currentIndex()!=n-1||current().editor!=last)return fail("reverse Backtab wrap");
        chord(last,Qt::Key_Tab,Qt::ControlModifier|Qt::ShiftModifier);
        if(stack->currentIndex()!=n-2)return fail("reverse Tab wrap");
        chord(current().editor,Qt::Key_Tab,Qt::ControlModifier);
        if(current().editor!=last)return fail("forward buffer selection");
        const auto original=last->toPlainText();
        last->moveCursor(QTextCursor::Start);last->setFocus();
        chord(last,Qt::Key_BracketRight,Qt::ControlModifier);
        if(last->toPlainText()==original)return fail("editor indent shortcut");
        chord(last,Qt::Key_Z,Qt::ControlModifier);
        if(last->toPlainText()!=original)return fail("editor undo after indentation");
        findReplace(true);findField->setText("query");
        auto before=last->toPlainText();const auto beforeExtra=last->extra.size();
        for(auto key:{Qt::Key_BracketRight,Qt::Key_BracketLeft,Qt::Key_D,Qt::Key_L})chord(findField,key,Qt::ControlModifier);
        chord(findField,Qt::Key_D,Qt::ControlModifier|Qt::ShiftModifier);
        chord(findField,Qt::Key_Up,Qt::ControlModifier|Qt::AltModifier);
        if(last->toPlainText()!=before||last->extra.size()!=beforeExtra)return fail("search field stole document editor mutation");
        chord(findField,Qt::Key_Tab,Qt::ControlModifier);
        if(stack->currentIndex()!=0)return fail("Ctrl+Tab from search field");
        closeSearch();
        // Exercise actual mapped-page load and contextual commands with a
        // small synthetic file; no arbitrary 33MiB disk write is necessary.
        QTemporaryFile f;if(!f.open())return fail("mapped fixture file");
        const QByteArray text=QByteArray("mapped line\n").repeated(50000);
        if(f.write(text)!=text.size()||!f.flush())return fail("mapped fixture write");
        openLarge(f.fileName());QApplication::processEvents();
        auto &mapped=current();
        if(!mapped.largeSize||!pageEditAction->isEnabled()||!pageNextAction->isEnabled()||pagePreviousAction->isEnabled()||!pageOffsetAction->isEnabled())return fail("first mapped page context");
        documentInfo();QApplication::processEvents();
        auto *info=findChild<QMenu*>("documentInfo");
        if(!info)return fail("mapped Document info popup");
        const auto actions=info->actions();
        const bool context=actions.contains(pageEditAction)&&actions.contains(pageNextAction)&&actions.contains(pagePreviousAction)&&actions.contains(pageOffsetAction);
        info->close();QApplication::processEvents();
        if(!context)return fail("mapped page actions absent from context");
        pageNextAction->trigger();
        if(mapped.offset<=0||!pagePreviousAction->isEnabled())return fail("mapped next page operation");
        pagePreviousAction->trigger();
        if(mapped.offset!=0||pagePreviousAction->isEnabled())return fail("mapped previous page operation");
        pageEditAction->trigger();
        if(mapped.editor->isReadOnly()||pageEditAction->isEnabled())return fail("mapped editing action state");
        tabs->setCurrentIndex(0);QApplication::processEvents();
        if(pageEditAction->isEnabled()||pageNextAction->isEnabled()||pagePreviousAction->isEnabled()||pageOffsetAction->isEnabled())return fail("mapped action leakage into normal buffer");
        fprintf(stderr,"MENU_NAV PASS five concise groups, Alt, buffer wrap, scoped edit keys, contextual mapped page actions\n");
        return true;
    }
    bool layoutEdgeSmoke() {
        add({},QStringLiteral("one two three\n").repeated(300),QStringLiteral("A long scratch buffer — name"),false);
        show();QApplication::processEvents();
        auto *editor=current().editor;
        for(int i=0;i<60;++i){auto cursor=editor->textCursor();cursor.movePosition(QTextCursor::End);cursor.insertText(QStringLiteral("x"));editor->setTextCursor(cursor);QApplication::processEvents();}
        findReplace(true);
        // Empty pattern makes these layout checks independent of asynchronous
        // search throughput. Every real widget must retain accessible bounds.
        findField->clear();replaceField->setText("replacement");
        int failed=0;
        auto check=[&](bool ok,const char *what,QSize requested){
            fprintf(stderr,"LAYOUT_EDGE %s %dx%d actual=%dx%d %s\n",ok?"PASS":"FAIL",
                    requested.width(),requested.height(),width(),height(),what);failed+=!ok;
        };
        auto settle=[](){for(int i=0;i<3;++i)QApplication::processEvents();};
        auto inside=[](QWidget *w,QWidget *parent){
            const QRect bounds(w->mapTo(parent,QPoint()),w->size());
            return parent->rect().contains(bounds)&&w->width()>=w->minimumSizeHint().width()&&w->height()>=w->minimumSizeHint().height();
        };
        auto verifySearch=[&](QSize requested){
            QList<QWidget*> controls;
            for(auto *w:searchPanel->findChildren<QWidget*>())
                if(w->isVisible()&&(qobject_cast<QCheckBox*>(w)||qobject_cast<QPushButton*>(w)||qobject_cast<QLineEdit*>(w)))
                    controls.append(w);
            bool fit=controls.size()>=10;
            for(int i=0;i<controls.size();++i){
                auto *a=controls[i];fit&=inside(a,searchPanel);
                const QRect r(a->mapTo(searchPanel,QPoint()),a->size());
                for(int j=i+1;j<controls.size();++j){
                    auto *b=controls[j];fit&=!r.intersects(QRect(b->mapTo(searchPanel,QPoint()),b->size()));
                }
            }
            check(fit,"all find/replace controls fit without overlap",requested);
            check(inside(searchPanel,centralWidget())&&editor->scrollHost->height()>0,"editor and find panel within window",requested);
        };
        for(const QSize requested:{QSize(900,650),QSize(360,540),QSize(360,950),QSize(1200,240),QSize(600,650),QSize(360,540),QSize(900,650)}){
            resize(requested);settle();
            check(width()<=requested.width()+2&&height()<=requested.height()+2,"find bar does not impose desktop-width window",requested);
            verifySearch(requested);
        }
        // Mirror the same responsive layout under RTL without recreating
        // either line edit or losing their input.
        const auto oldDirection=searchPanel->layoutDirection();auto *findIdentity=findField,*replaceIdentity=replaceField;
        searchPanel->setLayoutDirection(Qt::RightToLeft);resize(360,540);settle();verifySearch(QSize(360,540));
        check(findField==findIdentity&&replaceField==replaceIdentity&&replaceField->text()==QStringLiteral("replacement"),"RTL retains native search fields",QSize(360,540));
        searchPanel->setLayoutDirection(oldDirection);resize(900,650);settle();
        historyPanel->show();settle();
        auto *graph=historyGraph;
        for(const QSize requested:{QSize(640,500),QSize(1250,240),QSize(500,850),QSize(900,650),QSize(540,420)}){
            resize(requested);resizeDocks({historyPanel},{requested.width()/2},Qt::Horizontal);settle();
            check(width()<=requested.width()+2&&height()<=requested.height()+2,"dock and editor narrow/short geometry",requested);
            verifySearch(requested);
            auto *v=graph->verticalScrollBar(),*h=graph->horizontalScrollBar();
            check(graph->viewport()->width()>0&&graph->viewport()->height()>0&&v->pageStep()==graph->viewport()->height()&&h->pageStep()==graph->viewport()->width(),"graph scrollbar page and viewport agreement",requested);
            v->setValue(v->maximum());h->setValue(h->maximum());settle();
            const int last=int(graph->count())-1;
            if(last>=0){const QPointF pt=graph->viewportPoint(last);check(pt.y()>=0&&pt.y()<graph->viewport()->height(),"last revision visible at scroll maximum",requested);}
        }
        historyPanel->hide();closeSearch();resize(900,650);settle();
        notify(QStringLiteral("A deliberately long notification that must stay in the window when it is resized, without changing its text or creating new notifications."),60000);
        settle();resize(340,500);settle();
        check(notice->isVisible()&&rect().contains(notice->geometry()),"notice remains in bounds after resize",QSize(340,500));
        noticeTimer.stop();notice->hide();
        resize(900,650);settle();
        check(editor->toPlainText().endsWith(QString(60,'x')),"document unchanged by repeated layout changes",QSize(900,650));
        return failed==0;
    }
    bool tabLifetimeSmoke() {
        show(); activateWindow(); QApplication::processEvents();
        int failures=0;
        auto check=[&](bool ok,const char *name){fprintf(stderr,"TAB_LIFETIME %s %s\n",ok?"PASS":"FAIL",name);failures+=!ok;};
        auto postKey=[](Editor *target,QEvent::Type type,int key,Qt::KeyboardModifiers mods) {
            QCoreApplication::postEvent(target,new QKeyEvent(type,key,mods));
        };
        auto replacement=[&](QString name="Replacement"){
            add({}, "replacement text",name,false);
            return persist();
        };
        // Window-level QAction receives shortcuts from an Editor that has
        // already left the workspace, but still exists until DeferredDelete.
        add({}, "retired key", "Retired key",false);
        QPointer<Editor> old=current().editor;
        postKey(old,QEvent::KeyPress,Qt::Key_W,Qt::ControlModifier);
        closeDoc();
        if(!replacement()||!old)return false;
        QPointer<Editor> next=current().editor;
        int count=docs.size();
        QCoreApplication::sendPostedEvents(old,QEvent::KeyPress);
        const bool staleClose=!(current().editor==next&&docs.size()==count);
        QCoreApplication::sendPostedEvents(nullptr,QEvent::DeferredDelete);
        add({}, "live key","Live key",false);
        auto *keyControl=current().editor;
        const int keyCount=docs.size();
        postKey(keyControl,QEvent::KeyPress,Qt::Key_W,Qt::ControlModifier);
        QCoreApplication::sendPostedEvents(keyControl,QEvent::KeyPress);
        const bool liveClose=docs.size()==keyCount-1&&current().editor!=keyControl;
        if(liveClose||staleClose)check(!staleClose,"queued close shortcut");
        else fprintf(stderr,"TAB_LIFETIME SKIP queued close shortcut (no live Qt shortcut delivery)\n");
        QCoreApplication::sendPostedEvents(nullptr,QEvent::DeferredDelete);

        // App-wide Alt event filter must ignore old widget IDs as well.
        add({}, "retired alt", "Retired alt",false);
        old=current().editor;
        postKey(old,QEvent::KeyPress,Qt::Key_Alt,Qt::AltModifier);
        postKey(old,QEvent::KeyRelease,Qt::Key_Alt,Qt::NoModifier);
        closeDoc();
        if(!replacement()||!old)return false;
        const bool beforeMenu=menuVisible;
        QCoreApplication::sendPostedEvents(old,QEvent::KeyPress);
        QCoreApplication::sendPostedEvents(old,QEvent::KeyRelease);
        check(menuVisible==beforeMenu,"queued Alt toggle");
        QCoreApplication::sendPostedEvents(nullptr,QEvent::DeferredDelete);
        // Positive live shortcut on active editor; offscreen platforms
        // without an active window cannot meaningfully exercise Alt.
        if(isActiveWindow()){
            const bool before=menuVisible;
            postKey(current().editor,QEvent::KeyPress,Qt::Key_Alt,Qt::AltModifier);
            postKey(current().editor,QEvent::KeyRelease,Qt::Key_Alt,Qt::NoModifier);
            QCoreApplication::sendPostedEvents(current().editor,QEvent::KeyPress);
            QCoreApplication::sendPostedEvents(current().editor,QEvent::KeyRelease);
            check(menuVisible!=before,"live Alt toggle");
            menuVisible=before;menuBar()->setVisible(before);altPressed=false;
        }else fprintf(stderr,"TAB_LIFETIME SKIP live Alt (inactive offscreen window)\n");

        // Positive completer control proves ordinary activated() is live.
        add({}, "prefix","Live completion",false);
        auto *live=current().editor;
        live->moveCursor(QTextCursor::End);
        QMetaObject::invokeMethod(live->completer,[live]{
            live->completer->activated(QStringLiteral("expanded"));
        },Qt::QueuedConnection);
        QCoreApplication::sendPostedEvents(live->completer,QEvent::MetaCall);
        check(live->toPlainText()=="expanded","live completer");
        if(!persist())return false;

        // Queue identical native completer signal to an old clean tab.
        add({}, "retired","Retired completion",false);
        old=current().editor;old->moveCursor(QTextCursor::End);
        QMetaObject::invokeMethod(old->completer,[old]{
            if(old)old->completer->activated(QStringLiteral("late"));
        },Qt::QueuedConnection);
        closeDoc();
        if(!replacement()||!old)return false;
        next=current().editor;
        if(timer.isActive()||contentPending)return false;
        QCoreApplication::sendPostedEvents(old->completer,QEvent::MetaCall);
        check(old->toPlainText()=="retired"&&!timer.isActive()&&!contentPending&&
              current().editor==next&&next->toPlainText()=="replacement text","queued completer/extra checkpoint");
        QCoreApplication::sendPostedEvents(nullptr,QEvent::DeferredDelete);
        // A top-level completer popup must not leak a late Alt event into the
        // replacement window, and old scrollbar frame timers must stop.
        add({}, "alphabet alphanumeric al","Retired popup",false);
        old=current().editor;old->moveCursor(QTextCursor::End);old->suggest();
        QPointer<QAbstractItemView> popup=old->completer->popup();
        auto *frame=old->displayVerticalBar()->findChild<QTimer*>("mytedScrollFrame");
        if(!frame||!popup)return false;
        frame->start(1000);
        QCoreApplication::postEvent(popup,new QKeyEvent(QEvent::KeyPress,Qt::Key_Alt,Qt::AltModifier));
        QCoreApplication::postEvent(popup,new QKeyEvent(QEvent::KeyRelease,Qt::Key_Alt,Qt::NoModifier));
        const bool menuBeforePopup=menuVisible;
        closeDoc();if(!replacement()||!old)return false;
        check(old->retired()&&!frame->isActive()&&(!popup||!popup->isVisible()),"retired completion popup and frame timer");
        if(popup){
            QCoreApplication::sendPostedEvents(popup,QEvent::KeyPress);
            QCoreApplication::sendPostedEvents(popup,QEvent::KeyRelease);
        }
        check(menuVisible==menuBeforePopup,"retired top-level completion input");
        QCoreApplication::sendPostedEvents(nullptr,QEvent::DeferredDelete);

        // Actual fileDrop callback queued with a context-bound Qt MetaCall.
        // This avoids depending on desktop DnD seat setup in offscreen Qt.
        QTemporaryFile fixture;
        if(!fixture.open()||fixture.write("drop fixture")!=12||!fixture.flush())return false;
        const QStringList paths{fixture.fileName()};
        add({}, "retired drop","Retired drop",false); old=current().editor;
        QMetaObject::invokeMethod(old,[old,paths]{if(old&&old->fileDrop)old->fileDrop(paths);},Qt::QueuedConnection);
        closeDoc();
        if(!replacement()||!old)return false;
        next=current().editor;count=docs.size();
        QCoreApplication::sendPostedEvents(old,QEvent::MetaCall);
        check(current().editor==next&&docs.size()==count,"queued old file drop");
        QCoreApplication::sendPostedEvents(nullptr,QEvent::DeferredDelete);
        // Live drop remains usable; close any stale-opened fixture first.
        for(int i=0;i<docs.size();++i)if(docs[i].path==fixture.fileName()){
            stack->setCurrentIndex(i);closeDoc();break;
        }
        if(!replacement())return false;
        live=current().editor;
        QMetaObject::invokeMethod(live,[live,paths]{if(live->fileDrop)live->fileDrop(paths);},Qt::QueuedConnection);
        QCoreApplication::sendPostedEvents(live,QEvent::MetaCall);
        check(current().path==fixture.fileName()&&current().editor->toPlainText()=="drop fixture","live file drop");

        // A search result from a retired tab must not project onto another.
        add({}, "hit hit hit","Retired search",false);
        searchPanel->show();findField->setText("hit");
        countSearch();counter.waitForFinished();
        old=current().editor;closeDoc();
        add({}, "hit","Replacement search",false);
        QCoreApplication::processEvents();
        check(searchMessage->text()!="3 matches","retired search result ignored");
        countSearch();
        QElapsedTimer timeout;timeout.start();
        while(searchMessage->text()!="1 matches"&&timeout.elapsed()<2000){
            QApplication::processEvents();QThread::msleep(5);
        }
        check(searchMessage->text()=="1 matches","live replacement search result");
        closeSearch();

        // Stale rename uses a QLineEdit parented to tabs, not to the Editor.
        // Before old object destruction the stale signal must never rename a
        // replacement. An address-reuse ABA is allocator-dependent; avoid
        // claiming it is reproduced solely from a surviving overlay.
        add({}, "retired rename","Retired rename",false);
        old=current().editor;beginRename(stack->currentIndex());
        auto fields=tabs->findChildren<QLineEdit*>();
        if(fields.isEmpty())return false;
        QPointer<QLineEdit> field=fields.last();field->setText("late name");
        closeDoc();if(!replacement("Replacement rename"))return false;
        next=current().editor;
        const auto name=current().name;
        if(field)field->returnPressed();
        check(current().editor==next&&current().name==name,"queued rename stable owner");
        QCoreApplication::sendPostedEvents(nullptr,QEvent::DeferredDelete);
        // Exercise real allocator reuse when it occurs; the tab-owned line
        // edit can survive its originating Editor because deleteLater is
        // delivered only to that Editor below. No artificial pointer forging.
        add({}, "aba rename","ABA retired",false);
        old=current().editor;const auto address=reinterpret_cast<quintptr>(old.data());
        beginRename(stack->currentIndex());
        fields=tabs->findChildren<QLineEdit*>();
        if(fields.isEmpty())return false;
        field=fields.last();field->setText("late ABA name");
        closeDoc();
        QCoreApplication::sendPostedEvents(old->scrollHost,QEvent::DeferredDelete);
        if(old||!replacement("ABA replacement"))return false;
        const auto replacementAddress=reinterpret_cast<quintptr>(current().editor);
        if(field&&address==replacementAddress){
            const auto liveName=current().name;field->returnPressed();
            check(current().name==liveName,"rename ABA on actual allocator reuse");
        }else fprintf(stderr,"TAB_LIFETIME SKIP rename ABA (no allocator reuse or field retired)\n");
        QCoreApplication::sendPostedEvents(nullptr,QEvent::DeferredDelete);
        // Native overlay replacement/cancellation invalidates ownership even
        // if the originating Editor itself is still a live workspace tab.
        add({}, "live scratch","Live rename",false);
        beginRename(stack->currentIndex());
        fields=tabs->findChildren<QLineEdit*>();
        if(fields.isEmpty())return false;
        auto *first=fields.last();first->setText("superseded name");
        beginRename(stack->currentIndex());
        fields=tabs->findChildren<QLineEdit*>();
        if(fields.isEmpty()||fields.last()==first)return false;
        auto *second=fields.last();second->setText("live rename accepted");
        const auto initialName=current().name;
        first->returnPressed();
        check(current().name==initialName,"superseded rename is inert");
        second->returnPressed();
        check(current().name=="live rename accepted","live rename accepted");
        QCoreApplication::sendPostedEvents(nullptr,QEvent::DeferredDelete);

        beginRename(stack->currentIndex());
        fields=tabs->findChildren<QLineEdit*>();
        if(fields.isEmpty())return false;
        field=fields.last();field->setText("canceled name");
        auto *cancel=field->findChild<QShortcut*>();
        if(!cancel)return false;
        cancel->activated();
        if(field)field->returnPressed();
        check(current().name=="live rename accepted","canceled rename is inert");
        QCoreApplication::sendPostedEvents(nullptr,QEvent::DeferredDelete);

        // A tab context menu is a nested event loop; retiring its owner must
        // dismiss the menu synchronously rather than leave a stale row-index
        // rename action targeting the new tab.
        add({}, "context scratch","Context owner",false);
        const auto pt=tabs->tabRect(stack->currentIndex()).center();
        bool menuSeen=false,menuSurvives=false;
        QTimer::singleShot(0,this,[&] {
            QPointer<QMenu> menu;
            for(auto *widget:QApplication::topLevelWidgets())
                if(auto *m=qobject_cast<QMenu*>(widget);m&&m->isVisible())menu=m;
            if(!menu)return;
            menuSeen=true;closeDoc();replacement("Context replacement");
            menuSurvives=menu&&menu->isVisible();
            if(menu&&menu->isVisible())menu->close();
        });
        tabs->customContextMenuRequested(pt);
        check(menuSeen&&!menuSurvives&&current().name=="Context replacement","nested rename menu dismissed with owner");
        QCoreApplication::sendPostedEvents(nullptr,QEvent::DeferredDelete);
        fprintf(stderr,"TAB_LIFETIME RESULT failures=%d\n",failures);
        return failures==0;
    }
    bool dialogSmoke() {
        show();
        return confirmClose(true) == 1;
    }
    bool secondaryDialogSmoke(){
        show();
        auto larger=font();larger.setPointSizeF(qMax(16.,larger.pointSizeF()*1.5));setFont(larger);
        add({},"draft",QStringLiteral("a very long document name ").repeated(16),true);
        if(confirmClose(true)!=1||confirmClose(false,Keep)!=Keep||
           confirmClose(false,QMessageBox::Save)!=QMessageBox::Save||
           confirmClose(false,QMessageBox::Cancel)!=QMessageBox::Cancel)return false;
        const QJsonArray rows{QJsonObject{{"name","same.txt"},{"path","/synthetic/first/same.txt"}},
                              QJsonObject{{"name","same.txt"},{"path","/synthetic/second/same.txt"}},
                              QJsonObject{{"name","Draft"},{"path",""}}};
        bool sane=false;
        QTimer::singleShot(0,this,[&]{
            auto *d=findChild<QDialog*>("closedBuffersDialog");
            if(!d)return;
            auto *list=d->findChild<QTreeWidget*>("closedBuffersList");
            auto *box=d->findChild<QDialogButtonBox*>();
            QPushButton *open=nullptr;
            if(box)for(auto *button:box->buttons())if(box->buttonRole(button)==QDialogButtonBox::AcceptRole)
                open=qobject_cast<QPushButton*>(button);
            if(!list||!open||list->topLevelItemCount()!=3){d->reject();return;}
            sane=list->currentItem()==list->topLevelItem(2)&&open->isEnabled()&&
                list->topLevelItem(0)->text(1)=="/synthetic/first/same.txt"&&
                list->topLevelItem(1)->text(1)=="/synthetic/second/same.txt";
            list->clearSelection();sane&=!open->isEnabled();
            list->setCurrentItem(list->topLevelItem(0),0,QItemSelectionModel::ClearAndSelect);
            sane&=open->isEnabled();d->accept();
        });
        const int selected=chooseClosedBuffer(rows);
        return sane&&selected==0&&chooseClosedBuffer({})==-1;
    }
    void crashFixture() {
        add({}, "unsaved recovery", "Crash draft", true);
        persist();
        current().editor->moveCursor(QTextCursor::End);
        current().editor->insertPlainText(" fixture");
        show();
    }
    bool refreshFixture() {
        for (auto &d : docs)
            if (d.name == "refresh.txt" && d.editor->toPlainText() == "new disk text" &&
                !d.editor->document()->isModified())
                return true;
        return false;
    }
    bool recoveryFixture() {
        for (auto &d : docs)
            if (d.name == "Crash draft" && d.editor->toPlainText() == "unsaved recovery fixture" &&
                d.editor->document()->isModified())
                return true;
        return false;
    }
    bool sparseEditSmoke() {
        QTemporaryFile f;
        if (!f.open() || !f.resize(3LL * 1024 * 1024 * 1024))
            return false;
        qint64 at = 2LL * 1024 * 1024 * 1024;
        f.seek(at);
        QByteArray text(pageBytes, 'a');
        if (f.write(text) != text.size())
            return false;
        f.flush();
        openPath(f.fileName());
        auto &d = current();
        if (!loadPage(d, at) || !enablePageEdit(d))
            return false;
        d.editor->moveCursor(QTextCursor::Start);
        d.editor->insertPlainText("XYZ");
        if (!saveMapped(d))
            return false;
        QFile check(d.path);
        return check.open(QIODevice::ReadOnly) && check.size() == 3LL * 1024 * 1024 * 1024 + 3 &&
               check.seek(at) && check.read(5) == "XYZaa";
    }
    bool searchCountCoalescingSmoke() {
        show();QApplication::processEvents();
        // An empty query is a known constant even on a multi-megabyte
        // document; the former countSearch synchronously launched a worker
        // and copied its full UTF-16 text before returning.
        add({},QString("alpha beta gamma\n").repeated(230000),"empty search fixture");
        findField->clear();findReplace();QApplication::processEvents();
        const auto noJobVersion=countingVersion;
        if(counting||countPending||searchTimer->isActive()||searchMessage->text()!="0 matches")return false;
        current().editor->moveCursor(QTextCursor::End);current().editor->insertPlainText("x");
        QApplication::processEvents();QThread::msleep(120);QApplication::processEvents();
        if(counting||countPending||searchTimer->isActive()||countingVersion!=noJobVersion)return false;

        add({},"one two one three one","coalescing fixture");
        findField->setText("two");cancelSearchCount();
        // Deterministic blocked worker: do not rely on CPU speed or a
        // pathological regex. The real QFutureWatcher completion path runs.
        auto gate=std::make_shared<QSemaphore>();
        counting=true;countingVersion=queryVersion;
        counter.setFuture(QtConcurrent::run([gate]{gate->acquire();SearchResult r;r.count=99;return r;}));
        countSearch();
        findField->setText("one");countSearch();
        const auto deferredVersion=queryVersion;
        bool parked=counting&&countPending&&!searchTimer->isActive();
        QThread::msleep(220);QApplication::processEvents();
        parked=parked&&queryVersion==deferredVersion&&countPending&&!searchTimer->isActive();
        gate->release();
        if(!parked)return false;
        auto settle=[&](const QString &expected){
            QElapsedTimer clock;clock.start();
            while((counting||countPending||searchTimer->isActive()||searchMessage->text()!=expected)&&clock.elapsed()<3000){
                QApplication::processEvents();QThread::msleep(2);
            }
            return !counting&&!countPending&&!searchTimer->isActive()&&searchMessage->text()==expected;
        };
        if(!settle("3 matches")||countingVersion!=deferredVersion+1)return false;

        // Actual hidden window, not merely focus loss. Preserve latest
        // logical query while no snapshot/timer is admitted.
        hide();QApplication::processEvents();findField->setText("two");
        const auto hiddenVersion=countingVersion;
        countSearch();QThread::msleep(120);QApplication::processEvents();
        if(counting||!countPending||searchTimer->isActive()||countingVersion!=hiddenVersion)return false;
        show();QApplication::processEvents();
        if(!settle("1 matches"))return false;

        // An old worker completing after clearing the field must never
        // overwrite the immediate zero result or restart another job.
        gate=std::make_shared<QSemaphore>();
        counting=true;countingVersion=++queryVersion;
        counter.setFuture(QtConcurrent::run([gate]{gate->acquire();SearchResult r;r.count=99;return r;}));
        findField->clear();countSearch();const auto emptyVersion=countingVersion;
        const bool empty=searchMessage->text()=="0 matches"&&!countPending&&!searchTimer->isActive();
        gate->release();
        if(!empty||!settle("0 matches")||countingVersion!=emptyVersion)return false;
        fprintf(stderr,"Search count empty no worker/snapshot, completion-driven latest query, hidden resume and stale clear PASS\n");
        return true;
    }
    bool slimStyleSmoke() {
        add({},QStringLiteral("scroll line\n").repeated(600),QStringLiteral("slim style"),false);
        show();QApplication::processEvents();auto *e=current().editor;
        auto *bar=e->displayVertical;
        if(bar)fprintf(stderr,"STYLE_BAR width=%d height=%d range=%d min=%d hint=%d\n",bar->width(),bar->height(),bar->maximum(),bar->minimum(),bar->sizeHint().width());
        if(!bar||bar->width()!=6||bar->maximum()<=0){fprintf(stderr,"STYLE_GATE FAILED at %d\n",__LINE__);return false;}
        bar->setValue(bar->minimum());QApplication::processEvents();
        auto sliderOption=[](QScrollBar *bar){
            QStyleOptionSlider opt;opt.initFrom(bar);opt.rect=bar->rect();
            opt.orientation=bar->orientation();opt.minimum=bar->minimum();opt.maximum=bar->maximum();
            opt.sliderPosition=bar->sliderPosition();opt.sliderValue=bar->value();opt.pageStep=bar->pageStep();
            opt.singleStep=bar->singleStep();opt.upsideDown=bar->invertedAppearance();
            opt.subControls=QStyle::SC_All;return opt;
        };
        auto thumb=[&](QScrollBar *bar){auto opt=sliderOption(bar);return bar->style()->subControlRect(QStyle::CC_ScrollBar,&opt,QStyle::SC_ScrollBarSlider,bar);};
        auto verifyBar=[&](QScrollBar *bar){
            const auto opt=sliderOption(bar);
            const auto slider=thumb(bar);
            const auto groove=bar->style()->subControlRect(QStyle::CC_ScrollBar,&opt,QStyle::SC_ScrollBarGroove,bar);
            const auto before=bar->style()->subControlRect(QStyle::CC_ScrollBar,&opt,QStyle::SC_ScrollBarSubPage,bar);
            const auto after=bar->style()->subControlRect(QStyle::CC_ScrollBar,&opt,QStyle::SC_ScrollBarAddPage,bar);
            const bool vertical=bar->orientation()==Qt::Vertical;
            if(groove!=bar->rect()||!groove.contains(slider)||(vertical?slider.width():slider.height())!=6||
               (vertical?groove.height()-slider.height():groove.width()-slider.width())!=
               (vertical?before.height()+after.height():before.width()+after.width())||
               !bar->style()->subControlRect(QStyle::CC_ScrollBar,&opt,QStyle::SC_ScrollBarAddLine,bar).isEmpty()||
               !bar->style()->subControlRect(QStyle::CC_ScrollBar,&opt,QStyle::SC_ScrollBarSubLine,bar).isEmpty()||
               bar->style()->hitTestComplexControl(QStyle::CC_ScrollBar,&opt,slider.center(),bar)!=QStyle::SC_ScrollBarSlider){fprintf(stderr,"STYLE_GATE FAILED at %d\n",__LINE__);return false;}
            const auto pix=bar->grab();const auto image=pix.toImage();const qreal dpr=pix.devicePixelRatio();
            if(image.isNull()){fprintf(stderr,"STYLE_GATE FAILED at %d\n",__LINE__);return false;}
            const auto at=[&](int x,int y){return image.pixelColor(qBound(0,qFloor((x+.5)*dpr),image.width()-1),qBound(0,qFloor((y+.5)*dpr),image.height()-1));};
            const auto base=bar->palette().color(QPalette::Base);
            const auto a=vertical?at(0,slider.center().y()):at(slider.center().x(),0);
            const auto b=vertical?at(slider.width()-1,slider.center().y()):at(slider.center().x(),slider.height()-1);
            if(a.rgba()==base.rgba()||b.rgba()==base.rgba()){fprintf(stderr,"STYLE_THUMB invisible full-width thumb dpr=%.2f\n",dpr);return false;}
            const auto empty=!after.isEmpty()?after:before;
            if(!empty.isEmpty()&&at(empty.center().x(),empty.center().y()).rgba()!=base.rgba()){fprintf(stderr,"STYLE_GATE FAILED at %d\n",__LINE__);return false;}
            return true;
        };
        if(!verifyBar(bar)){fprintf(stderr,"STYLE_GATE FAILED at %d\n",__LINE__);return false;}
        // Real native mouse press/move/release: QScrollBar must still own
        // dragging and the editor proxy must commit it to the hidden native bar.
        auto drag=[&](QScrollBar *bar,QPoint from,QPoint to){
            QMouseEvent press(QEvent::MouseButtonPress,QPointF(from),QPointF(bar->mapToGlobal(from)),Qt::LeftButton,Qt::LeftButton,Qt::NoModifier);
            QApplication::sendEvent(bar,&press);if(!bar->isSliderDown()){fprintf(stderr,"STYLE_GATE FAILED at %d\n",__LINE__);return false;}
            QMouseEvent move(QEvent::MouseMove,QPointF(to),QPointF(bar->mapToGlobal(to)),Qt::NoButton,Qt::LeftButton,Qt::NoModifier);
            QApplication::sendEvent(bar,&move);
            QMouseEvent release(QEvent::MouseButtonRelease,QPointF(to),QPointF(bar->mapToGlobal(to)),Qt::LeftButton,Qt::NoButton,Qt::NoModifier);
            QApplication::sendEvent(bar,&release);return !bar->isSliderDown();
        };
        const QPoint from=thumb(bar).center(),to(from.x(),bar->height()/2);
        if(!drag(bar,from,to)||bar->value()<=bar->minimum()||e->verticalScrollBar()->value()<=0||!verifyBar(bar)){fprintf(stderr,"STYLE_GATE FAILED at %d\n",__LINE__);return false;}
        // Horizontal and inverted geometry on a real scrollbar sharing the
        // scoped proxy, independent of whether wrapping currently needs one.
        QScrollBar horizontal(Qt::Horizontal,this);horizontal.setObjectName("pixelHorizontalScrollBar");horizontal.setRange(-20,180);horizontal.setPageStep(20);
        horizontal.resize(180,6);horizontal.setValue(80);horizontal.show();QApplication::processEvents();
        if(!verifyBar(&horizontal)){fprintf(stderr,"STYLE_GATE FAILED at %d\n",__LINE__);return false;}
        horizontal.setInvertedAppearance(true);horizontal.setValue(20);if(!verifyBar(&horizontal)){fprintf(stderr,"STYLE_GATE FAILED at %d\n",__LINE__);return false;}
        // Explicit light/dark palettes prove actual cross-axis gloss, not a
        // hidden/flat replacement or a hard-coded color. Keep app palette intact.
        for(bool dark:{false,true}){
            auto palette=horizontal.palette();palette.setColor(QPalette::Base,dark?QColor(25,26,27):QColor(245,246,247));
            palette.setColor(QPalette::Text,dark?QColor(245,246,247):QColor(25,26,27));palette.setColor(QPalette::Mid,QColor(120,130,140));
            auto o=sliderOption(&horizontal);o.palette=palette;o.state=QStyle::State_Enabled;
            QImage image(QSize(180,6)*horizontal.devicePixelRatioF(),QImage::Format_ARGB32_Premultiplied);image.setDevicePixelRatio(horizontal.devicePixelRatioF());image.fill(Qt::transparent);
            {QPainter painter(&image);horizontal.style()->drawComplexControl(QStyle::CC_ScrollBar,&o,&painter,&horizontal);}
            const auto r=thumb(&horizontal);const int x=qBound(0,int((r.center().x()+.5)*image.devicePixelRatio()),image.width()-1);
            if(image.pixelColor(x,0)==image.pixelColor(x,image.height()-1)||image.pixelColor(x,0)==palette.color(QPalette::Base)||image.pixelColor(x,image.height()-1)==palette.color(QPalette::Base))return false;
        }
        horizontal.hide();
        bool menuOk=false;
        QTimer::singleShot(0,this,[&]{
            auto *menu=e->findChild<QMenu*>("editorContextMenu");if(!menu)return;
            const auto actions=menu->actions();if(actions.size()!=9){menu->close();return;}
            auto *selected=actions.last();menu->setActiveAction(selected);menu->repaint();
            const auto row=menu->actionGeometry(selected);const auto pix=menu->grab();const auto image=pix.toImage();const qreal dpr=pix.devicePixelRatio();
            const auto color=TedSurface::mix(TedSurface::color(qApp->palette(),menu->palette().currentColorGroup(),TedSurface::Region::Chrome),menu->palette().color(QPalette::Highlight),.32);
            auto edge=[&](QPoint p){return image.pixelColor(qBound(0,qFloor((p.x()+.5)*dpr),image.width()-1),qBound(0,qFloor((p.y()+.5)*dpr),image.height()-1));};
            menuOk=!image.isNull()&&row.left()==1&&row.width()==menu->width()-2&&row.height()>=24&&
              menu->style()->pixelMetric(QStyle::PM_MenuPanelWidth,nullptr,menu)==1&&
              menu->style()->pixelMetric(QStyle::PM_SmallIconSize,nullptr,menu)==16&&
              edge(row.topLeft()+QPoint(1,1)).rgba()==color.rgba()&&edge(row.topRight()+QPoint(-1,1)).rgba()==color.rgba()&&
              edge(row.bottomLeft()+QPoint(1,-1)).rgba()==color.rgba()&&edge(row.bottomRight()+QPoint(-1,-1)).rgba()==color.rgba();
            if(!qEnvironmentVariableIsEmpty("MYTED_THEME_SHOTS"))pix.save(QDir(qEnvironmentVariable("MYTED_THEME_SHOTS")).filePath("editor-sharp-menu.png"));
            selected->trigger();menu->close();
        });
        QContextMenuEvent right(QContextMenuEvent::Mouse,QPoint(30,30),e->viewport()->mapToGlobal(QPoint(30,30)));
        QApplication::sendEvent(e->viewport(),&right);
        if(!menuOk||!e->textCursor().hasSelection()){fprintf(stderr,"STYLE_GATE FAILED at %d\n",__LINE__);return false;}
        fprintf(stderr,"SLIM_STYLE PASS dpr=%.2f width=%d native drag and square selected row pixels\n",devicePixelRatioF(),bar->width());
        return true;
    }
    bool themeRegionsSmoke() {
        // Native light/dark and flat palettes, with a live palette change on
        // one actual window rather than constructing a new themed window.
        const auto original=qApp->palette();
        resize(1000,700);show();add({},"one\ntwo\n","regions.txt");
        auto *e=current().editor;
        findReplace();menuBar()->show();historyPanel->show();
        auto fail=[](const char *what){fprintf(stderr,"THEME_REGIONS FAIL %s\n",what);return false;};
        for(int kind=0;kind<3;++kind){
            QPalette native=original;
            const QColor base=kind==1?QColor(253,251,249):QColor(35,38,41);
            const QColor text=kind==1?QColor(20,25,30):QColor(239,240,241);
            native.setColor(QPalette::Base,base);
            native.setColor(QPalette::Window,kind==2?base:kind==1?QColor(239,236,233):QColor(49,54,59));
            native.setColor(QPalette::Text,text);native.setColor(QPalette::WindowText,text);
            qApp->setPalette(native);
            for(int i=0;i<3;++i)QApplication::processEvents();
            const auto chrome=TedSurface::color(native,TedSurface::Region::Chrome);
            const auto side=TedSurface::color(native,TedSurface::Region::Side);
            const auto popup=chrome;
            const auto tooltip=QToolTip::palette();
            for(auto group:{QPalette::Active,QPalette::Inactive,QPalette::Disabled})
                if(tooltip.color(group,QPalette::ToolTipBase)!=TedSurface::color(native,group,TedSurface::Region::Chrome)||
                   tooltip.color(group,QPalette::ToolTipText)!=native.color(group,QPalette::WindowText))return fail("tooltip fallback or stale palette");
            if(chrome.rgba()==base.rgba()||side.rgba()==base.rgba()||side.rgba()==chrome.rgba())return fail("indistinguishable surfaces");
            if(e->palette().color(QPalette::Base).rgba()!=base.rgba()||qApp->palette().color(QPalette::Base).rgba()!=base.rgba()||
                e->palette().color(QPalette::Text).rgba()!=text.rgba())return fail("editor or global roles overridden");
            for(auto *region:{tabStrip,searchPanel,static_cast<QWidget*>(menuBar())})
                if(region->palette().color(QPalette::Window).rgba()!=chrome.rgba())return fail("navigation/search palette not refreshed");
            if(findField->palette().color(QPalette::Base).rgba()!=base.rgba())return fail("line edit base overridden");
            // Exercise the actual editor's scoped native tab shape with
            // dark/light/flat palettes, not an unrelated standalone painter.
            QStyleOptionTab tab;tab.initFrom(tabs);tab.rect=QRect(0,0,100,26);
            tab.shape=QTabBar::RoundedNorth;tab.state=QStyle::State_Enabled|QStyle::State_Selected;
            QImage tabPixels(tab.rect.size(),QImage::Format_ARGB32);
            {QPainter p(&tabPixels);tabs->style()->drawControl(QStyle::CE_TabBarTabShape,&tab,&p,tabs);}
            if(tabPixels.pixelColor(50,5).rgba()!=tab.palette.color(QPalette::Base).rgba()||
               tabPixels.pixelColor(50,25).rgba()!=tab.palette.color(QPalette::Highlight).rgba()||
               tabPixels.pixelColor(50,23).rgba()!=tab.palette.color(QPalette::Base).rgba())return fail("flat accent tab");
            tab.state=QStyle::State_Enabled|QStyle::State_MouseOver;
            {QPainter p(&tabPixels);tabs->style()->drawControl(QStyle::CE_TabBarTabShape,&tab,&p,tabs);}
            if(tabPixels.pixelColor(50,5).rgba()!=TedSurface::mix(tab.palette.color(QPalette::Window),tab.palette.color(QPalette::Highlight),.12).rgba())return fail("tab hover tint");
            auto*close=qobject_cast<QToolButton*>(tabs->tabButton(tabs->currentIndex(),QTabBar::RightSide));
            if(!close||close->icon().isNull()||close->width()<close->iconSize().width()+4||!newBufferButton||newBufferButton->height()<newBufferButton->fontMetrics().height()+8||
               !minimizeButton||minimizeButton->icon().isNull()||!maximizeButton||maximizeButton->icon().isNull()||!closeWindowButton||closeWindowButton->icon().isNull())return fail("native chrome icon geometry");
            e->showHistory(historyPanel,historyGraph);QApplication::processEvents();
            if(historyGraph->palette().color(QPalette::Base).rgba()!=side.rgba())return fail("history theme not refreshed");
            const auto image=historyGraph->viewport()->grab().toImage();
            if(image.isNull()||image.pixelColor(image.width()-2,image.height()-2).rgba()!=side.rgba())return fail("history painted wrong background");
            const auto search=searchPanel->grab().toImage();
            if(search.isNull()||search.pixelColor(1,1).rgba()!=chrome.rgba())return fail("search painted wrong background");
            QMenu menu(this);QStyleOptionMenuItem item;item.initFrom(&menu);item.rect=QRect(0,0,100,25);
            item.menuItemType=QStyleOptionMenuItem::Normal;item.state=QStyle::State_Enabled;
            QImage pixels(item.rect.size(),QImage::Format_ARGB32);pixels.fill(Qt::transparent);
            {QPainter p(&pixels);menu.style()->drawPrimitive(QStyle::PE_PanelMenu,&item,&p,&menu);}
            if(pixels.pixelColor(1,1).rgba()!=popup.rgba()||pixels.pixelColor(0,0).rgba()==popup.rgba())return fail("menu panel tint/frame");
            {QPainter p(&pixels);menu.style()->drawControl(QStyle::CE_MenuItem,&item,&p,&menu);}
            if(pixels.pixelColor(0,0).rgba()!=popup.rgba())return fail("menu row tint");
            item.state|=QStyle::State_Selected;
            {QPainter p(&pixels);menu.style()->drawControl(QStyle::CE_MenuItem,&item,&p,&menu);}
            if(pixels.pixelColor(0,0).rgba()!=TedSurface::mix(popup,native.color(QPalette::Highlight),.32).rgba())return fail("subtle square selection");
        }
        // Distinguish the effective menu color groups; a solid checked
        // marker uses exactly the same foreground as text (no glyph AA).
        QPalette grouped=original;
        grouped.setColor(QPalette::Active,QPalette::Base,QColor(26,30,35));
        grouped.setColor(QPalette::Active,QPalette::Window,QColor(40,45,50));
        grouped.setColor(QPalette::Active,QPalette::WindowText,QColor(250,250,250));
        grouped.setColor(QPalette::Active,QPalette::Highlight,QColor(30,110,180));
        grouped.setColor(QPalette::Active,QPalette::HighlightedText,QColor(255,255,255));
        grouped.setColor(QPalette::Inactive,QPalette::Base,QColor(235,236,238));
        grouped.setColor(QPalette::Inactive,QPalette::Window,QColor(210,215,220));
        grouped.setColor(QPalette::Inactive,QPalette::WindowText,QColor(15,25,35));
        grouped.setColor(QPalette::Inactive,QPalette::Highlight,QColor(170,200,230));
        grouped.setColor(QPalette::Inactive,QPalette::HighlightedText,QColor(20,35,50));
        grouped.setColor(QPalette::Disabled,QPalette::Base,QColor(80,82,84));
        grouped.setColor(QPalette::Disabled,QPalette::Window,QColor(105,108,110));
        grouped.setColor(QPalette::Disabled,QPalette::WindowText,QColor(160,164,168));
        qApp->setPalette(grouped);QApplication::processEvents();
        QMenu menu(this);QStyleOptionMenuItem item;item.initFrom(&menu);
        item.rect=QRect(0,0,100,25);item.direction=Qt::LeftToRight;
        item.menuItemType=QStyleOptionMenuItem::Normal;
        item.menuHasCheckableItems=true;item.checkType=QStyleOptionMenuItem::Exclusive;item.checked=true;
        for(auto group:{QPalette::Active,QPalette::Inactive,QPalette::Disabled}){
            const bool enabled=group!=QPalette::Disabled;
            item.palette=grouped;
            // Explicit disabled state must win even when supplied an active palette.
            item.palette.setCurrentColorGroup(enabled?group:QPalette::Active);
            item.state=enabled?QStyle::State_Enabled:QStyle::State_None;
            const auto surface=TedSurface::color(grouped,group,TedSurface::Region::Chrome);
            const auto foreground=grouped.color(group,QPalette::WindowText);
            const auto outline=TedSurface::mix(surface,foreground,.13);
            QImage pixels(item.rect.size(),QImage::Format_ARGB32);pixels.fill(Qt::transparent);
            {QPainter p(&pixels);menu.style()->drawPrimitive(QStyle::PE_PanelMenu,&item,&p,&menu);}
            if(pixels.pixelColor(1,1).rgba()!=surface.rgba()||pixels.pixelColor(0,0).rgba()!=outline.rgba())return fail("menu color-group panel/frame");
            {QPainter p(&pixels);menu.style()->drawControl(QStyle::CE_MenuItem,&item,&p,&menu);}
            if(pixels.pixelColor(0,0).rgba()!=surface.rgba()||pixels.pixelColor(12,12).rgba()!=foreground.rgba())return fail("menu color-group row foreground/surface");
            item.state|=QStyle::State_Selected;
            {QPainter p(&pixels);menu.style()->drawControl(QStyle::CE_MenuItem,&item,&p,&menu);}
            const auto selectedBg=enabled?TedSurface::mix(surface,grouped.color(group,QPalette::Highlight),.32):surface;
            const auto selectedFg=foreground;
            if(pixels.pixelColor(0,0).rgba()!=selectedBg.rgba()||pixels.pixelColor(12,12).rgba()!=selectedFg.rgba())return fail("menu color-group selected contrast");
        }
        // Real native menu layout: later shortcut cannot consume the
        // already measured earlier title, and no submenu column is charged
        // when none exists. Qt still owns shortcut dispatch and positioning.
        QMenu columnsMenu(this);
        auto *first=columnsMenu.addAction("A reasonably long first menu action");
        auto *last=columnsMenu.addAction("Later");last->setShortcut(QKeySequence("Ctrl+Shift+Alt+K"));last->setShortcutVisibleInContextMenu(true);
        columnsMenu.ensurePolished();columnsMenu.resize(columnsMenu.sizeHint());
        const auto fm=columnsMenu.fontMetrics();
        const int titleWidth=fm.horizontalAdvance(first->text()),shortcutWidth=fm.horizontalAdvance(last->shortcut().toString(QKeySequence::NativeText));
        if(columnsMenu.actionGeometry(first).width()<titleWidth+14||columnsMenu.actionGeometry(last).width()<fm.horizontalAdvance(last->text())+shortcutWidth+26)return fail("native menu shortcut geometry");
        qApp->setPalette(original);fprintf(stderr,"THEME_REGIONS PASS live dark/light/flat palette, tab shape, icons and menu pixels\n");return true;
    }
    bool themeVisibilitySmoke() {
        // Private app palette simulates the platform delivering its actual
        // live theme; production must not override global or document roles.
        QPalette dark=qApp->palette();
        dark.setColor(QPalette::Window,QColor(49,54,59));
        dark.setColor(QPalette::Base,QColor(35,38,41));
        dark.setColor(QPalette::Text,QColor(239,240,241));
        dark.setColor(QPalette::WindowText,QColor(239,240,241));
        dark.setColor(QPalette::Highlight,QColor(17,123,190));
        qApp->setPalette(dark);theme();
        show();add({},"let value = 42;\n","theme.rs");QApplication::processEvents();
        auto *e=current().editor;e->setReadOnly(false);
        const auto rolesMatch=[&](const QPalette &expected){
            for(auto role:{QPalette::Window,QPalette::Base,QPalette::Text,QPalette::WindowText,
                           QPalette::Highlight,QPalette::HighlightedText,QPalette::Button,QPalette::ButtonText})
                if(qApp->palette().color(role)!=expected.color(role)||e->palette().color(role)!=expected.color(role)){fprintf(stderr,"STYLE_ROLE %d expected=%s app=%s editor=%s\n",int(role),qPrintable(expected.color(role).name()),qPrintable(qApp->palette().color(role).name()),qPrintable(e->palette().color(role).name()));return false;}
            return true;
        };
        if(!rolesMatch(dark)||!e->highlight->dark||
           qApp->styleSheet().contains("QMenu")||qApp->styleSheet().contains("QScrollBar")){fprintf(stderr,"STYLE_GATE FAILED at %d\n",__LINE__);return false;}
        QPalette light=dark;
        light.setColor(QPalette::Window,QColor(239,236,233));
        light.setColor(QPalette::Base,QColor(253,251,249));
        light.setColor(QPalette::Text,QColor(20,25,30));
        light.setColor(QPalette::WindowText,QColor(22,27,32));
        light.setColor(QPalette::Highlight,QColor(160,50,170));
        qApp->setPalette(light);
        for(int i=0;i<3;++i)QApplication::processEvents();
        if(!rolesMatch(light)||e->highlight->dark){fprintf(stderr,"STYLE_GATE FAILED at %d\n",__LINE__);return false;}
        qApp->setPalette(dark);for(int i=0;i<3;++i)QApplication::processEvents();
        if(!rolesMatch(dark)||!e->highlight->dark){fprintf(stderr,"STYLE_GATE FAILED at %d\n",__LINE__);return false;}
        e->moveCursor(QTextCursor::End);e->insertPlainText("next");auto edited=e->toPlainText();
        bool menuOk=false;QTimer::singleShot(0,this,[&]{
            auto *menu=e->findChild<QMenu*>("editorContextMenu");if(!menu)return;
            const auto actions=menu->actions();
            menuOk=actions.size()==9&&actions[0]->text()=="Undo"&&actions[0]->isEnabled()&&
                actions[1]->text()=="Redo"&&!actions[1]->isEnabled()&&
                actions[1]->shortcuts().contains(QKeySequence("Ctrl+Y"))&&actions[1]->shortcuts().contains(QKeySequence("Ctrl+Shift+Z"))&&actions.last()->text()=="Select all";
            if(!qEnvironmentVariableIsEmpty("MYTED_THEME_SHOTS"))
                menu->grab().save(QDir(qEnvironmentVariable("MYTED_THEME_SHOTS")).filePath("editor-native-menu.png"));
            if(menuOk)actions[0]->trigger();
            menu->close();
        });
        QContextMenuEvent right(QContextMenuEvent::Mouse,QPoint(30,30),e->viewport()->mapToGlobal(QPoint(30,30)));
        QApplication::sendEvent(e->viewport(),&right);
        if(!menuOk||e->toPlainText()==edited){fprintf(stderr,"STYLE_GATE FAILED at %d\n",__LINE__);return false;}
        QApplication::processEvents();
        e->setFocus();
        auto chord=[](QWidget *target,int key,Qt::KeyboardModifiers modifiers){
            QKeyEvent press(QEvent::KeyPress,key,modifiers);
            QApplication::sendEvent(target,&press);
            QKeyEvent release(QEvent::KeyRelease,key,modifiers);
            QApplication::sendEvent(target,&release);
        };
        QAction *redoMenu=nullptr;
        for(auto *action:actions())if(action->text()=="Redo")redoMenu=action;
        if(!redoMenu||!redoMenu->shortcuts().contains(QKeySequence("Ctrl+Y"))||
           !redoMenu->shortcuts().contains(QKeySequence("Ctrl+Shift+Z"))){fprintf(stderr,"STYLE_GATE FAILED at %d\n",__LINE__);return false;}
        chord(e,Qt::Key_Y,Qt::ControlModifier);if(e->toPlainText()!=edited){fprintf(stderr,"STYLE_GATE FAILED at %d\n",__LINE__);return false;}
        chord(e,Qt::Key_Z,Qt::ControlModifier);if(e->toPlainText()==edited){fprintf(stderr,"STYLE_GATE FAILED at %d\n",__LINE__);return false;}
        chord(e,Qt::Key_Z,Qt::ControlModifier|Qt::ShiftModifier);if(e->toPlainText()!=edited){fprintf(stderr,"STYLE_GATE FAILED at %d\n",__LINE__);return false;}
        findReplace();findField->setText("needle");
        chord(findField,Qt::Key_Z,Qt::ControlModifier);
        chord(findField,Qt::Key_Y,Qt::ControlModifier);
        chord(findField,Qt::Key_Z,Qt::ControlModifier|Qt::ShiftModifier);
        if(e->toPlainText()!=edited){fprintf(stderr,"STYLE_GATE FAILED at %d\n",__LINE__);return false;}
        closeSearch();
        if(!qEnvironmentVariableIsEmpty("MYTED_THEME_SHOTS"))
            grab().save(QDir(qEnvironmentVariable("MYTED_THEME_SHOTS")).filePath("editor-native-theme.png"));
        hide();QApplication::processEvents();
        e->moveCursor(QTextCursor::End);e->insertPlainText(" hidden");
        const auto hidden=e->toPlainText();
        if(!hidden.endsWith(" hidden")||!e->highlight->visualWorkPending()||e->highlight->visualTimerActive()){fprintf(stderr,"STYLE_GATE FAILED at %d\n",__LINE__);return false;}
        QApplication::processEvents();e->undo();e->redo();
        if(e->toPlainText()!=hidden||e->highlight->visualTimerActive()){fprintf(stderr,"STYLE_GATE FAILED at %d\n",__LINE__);return false;}
        show();QApplication::processEvents();e->highlight->waitForHighlight();
        if(e->toPlainText()!=hidden){fprintf(stderr,"STYLE_GATE FAILED at %d\n",__LINE__);return false;}
        fprintf(stderr,"Native theme/context history and hidden/exposure-gated visual work PASS\n");
        return true;
    }
    bool multicursorProjectionSmoke() {
        Editor e;e.resize(640,180);e.highlight->overrideLanguage="Plain Text";
        constexpr int count=50000;
        e.setPlainText(QStringLiteral("word x\n").repeated(count));e.show();QApplication::processEvents();
        QList<Selection> ranges;ranges.reserve(count);
        for(int i=0;i<count;++i){const int pos=i*7;ranges.append({pos,pos+(i%2?3:0)});}
        // Exercise production selection mutation, including a primary caret
        // and its synchronous viewport signals.
        e.selectMatches(std::move(ranges));QApplication::processEvents();
        auto parity=[&]{
            const auto [lo,hi]=e.visibleRange();const auto actual=e.extraSelections();
            qsizetype seen=0;
            for(const auto &c:std::as_const(e.extra))
                if(c.hasSelection()&&qMax(c.anchor,c.pos)>=lo&&qMin(c.anchor,c.pos)<=hi){
                    if(seen>=actual.size()||actual[seen].cursor.anchor()!=c.anchor||actual[seen].cursor.position()!=c.pos)return false;
                    ++seen;
                }
            return actual.size()==seen;
        };
        for(int target:{0,count/2,count-20}){
            e.verticalScrollBar()->setValue(target);QApplication::processEvents();
            const auto [lo,hi]=e.visibleRange();const auto [first,last]=e.visibleExtraSpan(lo,hi);
            if(last-first>64||first<0||last>e.extra.size()||!parity())return false;
        }
        // Inserting before all ranges maps their endpoints monotonically;
        // scrolling should still use the bounded span without revalidation.
        QTextCursor edit(e.document());edit.setPosition(0);edit.insertText("z");
        e.verticalScrollBar()->setValue(count/2);QApplication::processEvents();
        auto [lo,hi]=e.visibleRange();
        auto [first,last]=e.visibleExtraSpan(lo,hi);
        if(last-first>64||!parity())return false;
        // Reversed, overlapping, unsorted ranges must retain their original
        // presentation order; do not reorder primary/drag semantics.
        const int pos=lo+1;
        const auto primary=e.textCursor();
        e.extra={{pos+3,pos},{pos+1,pos+4},{0,2},{pos+6,pos+6}};
        e.paintCursors();
        if(e.visibleExtraSpan(lo,hi)!=QPair<qsizetype,qsizetype>{0,e.extra.size()}||!parity()||e.textCursor()!=primary)return false;
        fprintf(stderr,"MULTICURSOR_PROJECTION PASS 50000 ranges, bounded visible span, edit mapping and arbitrary ordering parity\n");
        return true;
    }
    bool pixelScrollSmoke() {
        show();add({},QString("a sample line with emoji 👨‍👩‍👧‍👦 and wrapped words ").repeated(10)+"\n"+QString("second physical paragraph\n").repeated(300),"pixel scroll");
        auto *e=current().editor;e->highlight->overrideLanguage="Plain Text";resize(620,460);QApplication::processEvents();
        auto *bar=e->displayVerticalBar();auto *native=e->verticalScrollBar();
        if(!bar->isVisible()||bar==native||bar->maximum()<=native->maximum())return false;
        const auto text=e->toPlainText();
        QTextCursor probe(e->document());probe.setPosition(65);
        auto visual=[&]{return e->viewport()->mapTo(e->scrollHost,e->cursorRect(probe).topLeft()).y();};
        auto wheel=[&](int dy,Qt::ScrollPhase phase,bool pixel=true){
            QPointF pos(20,40);QWheelEvent event(pos,e->viewport()->mapToGlobal(pos.toPoint()),pixel?QPoint(0,dy):QPoint(),pixel?QPoint():QPoint(0,dy),Qt::NoButton,Qt::NoModifier,phase,false);
            QApplication::sendEvent(e->viewport(),&event);QApplication::processEvents();
        };
        bar->setValue(0);QApplication::processEvents();const int start=visual();
        wheel(0,Qt::ScrollBegin);wheel(-1,Qt::ScrollUpdate);
        if(native->value()!=0||visual()!=start-1||bar->value()==0)return false;
        wheel(-2,Qt::ScrollUpdate);wheel(-3,Qt::ScrollMomentum);
        if(visual()!=start-6)return false;
        wheel(0,Qt::ScrollEnd);
        if(visual()!=start-6)return false;
        wheel(6,Qt::ScrollUpdate);if(native->value()!=0||visual()!=start)return false;
        const int step=e->currentLineStep();
        wheel(-(step+3),Qt::ScrollUpdate);
        if(native->value()!=1||qAbs(visual()-(start-step-3))>1)return false;
        // Selection and hit coordinates stay native-local after child motion.
        QTextCursor selected(e->document());selected.setPosition(85);selected.setPosition(92,QTextCursor::KeepAnchor);e->setTextCursor(selected);
        const auto center=e->cursorRect(selected).center();
        if(qAbs(e->cursorForPosition(center).position()-selected.position())>1)return false;
        const auto preserved=e->textCursor();
        wheel(-1,Qt::ScrollMomentum);
        if(e->textCursor()!=preserved||e->toPlainText()!=text)return false;
        bar->setValue(bar->maximum()/2);QApplication::processEvents();
        if(native->value()<native->maximum()/3||native->value()>native->maximum()*2/3)return false;
        bar->setValue(bar->maximum());QApplication::processEvents();
        if(native->value()!=native->maximum()||e->clippedRows().first!=0)return false;
        bar->setValue(0);QApplication::processEvents();if(native->value()!=0)return false;
        fprintf(stderr,"Pixel scroll actual wrapped subline, platform momentum, selection/hit and scrollbar PASS; line step=%d proxy max=%d native max=%d\n",step,bar->maximum(),native->maximum());
        return true;
    }
    bool pagedShiftWheelSmoke() {
        // No actual mapped file: use the exact native editor/scroll host
        // and observe the same page callback the workspace installs.
        auto *e=new Editor;
        EditorScrollHost host(e);
        host.resize(540,360);
        e->setLineWrapMode(QPlainTextEdit::NoWrap);
        e->highlight->overrideLanguage="Plain Text";
        e->setPlainText((QString(180,'x')+'\n').repeated(100));
        host.show();QApplication::processEvents();
        auto *v=e->verticalScrollBar(),*h=e->horizontalScrollBar();
        QList<bool> pages;
        e->pageScroll=[&](bool next){pages.append(next);};
        auto wheel=[&](int dy,bool pixel,Qt::KeyboardModifiers mods,Qt::ScrollPhase phase){
            QPointF pos(20,40);
            QWheelEvent event(pos,e->viewport()->mapToGlobal(pos.toPoint()),
                pixel?QPoint(0,dy):QPoint(),pixel?QPoint():QPoint(0,dy),
                Qt::NoButton,mods,phase,false);
            QApplication::sendEvent(e->viewport(),&event);QApplication::processEvents();
        };
        auto boundary=[&](bool bottom){
            auto *proxy=e->displayVerticalBar();
            proxy->setValue(bottom?proxy->maximum():proxy->minimum());
            QApplication::processEvents();
            return v->maximum()>v->minimum()
                &&v->value()==(bottom?v->maximum():v->minimum())
                &&e->clippedRows().first==0;
        };
        if(h->maximum()-h->minimum()<32)return false;
        for(bool bottom:{false,true}){
            for(bool pixel:{false,true}){
                pages.clear();if(!boundary(bottom))return false;
                h->setValue((h->minimum()+h->maximum())/2);
                const int before=h->value();
                wheel(bottom?(pixel?-8:-120):(pixel?8:120),pixel,Qt::ShiftModifier,
                      pixel?Qt::ScrollUpdate:Qt::NoScrollPhase);
                if(!pages.isEmpty()||!(bottom?h->value()>before:h->value()<before)
                   ||v->value()!=(bottom?v->maximum():v->minimum()))return false;
                const int after=h->value();
                wheel(0,true,Qt::ShiftModifier,Qt::ScrollEnd);
                if(!pages.isEmpty()||h->value()!=after)return false;
                if(!boundary(bottom))return false;
                wheel(bottom?(pixel?-8:-120):(pixel?8:120),pixel,Qt::NoModifier,
                      pixel?Qt::ScrollMomentum:Qt::NoScrollPhase);
                if(pages!=QList<bool>{bottom}||h->value()!=after)return false;
            }
        }
        // Shift still follows the ordinary vertical fallback when no
        // horizontal range exists; Ctrl never enters the page callback.
        e->setPlainText(QStringLiteral("short line\n").repeated(100));
        QApplication::processEvents();
        if(h->maximum()!=0||!boundary(false))return false;
        pages.clear();
        wheel(120,false,Qt::ControlModifier,Qt::NoScrollPhase);
        if(!pages.isEmpty()||!boundary(false))return false;
        wheel(120,false,Qt::ShiftModifier,Qt::NoScrollPhase);
        if(pages!=QList<bool>{false})return false;
        fprintf(stderr,"PAGED_SHIFT_WHEEL PASS native top/bottom angle/pixel horizontal precedence, vertical and no-overflow fallback\n");
        return true;
    }
    bool scrollEndSmoke() {
        Editor e;
        e.resize(640, 480);
        e.show();
        for (const auto &text : {QString("first\nlast"), QString("line\n").repeated(100), QString("only")}) {
            e.setPlainText(text);
            QApplication::processEvents();
            auto *bar = e.verticalScrollBar();
            bar->setValue(bar->maximum());
            QApplication::processEvents();
            QTextCursor end(e.document());
            end.movePosition(QTextCursor::End);
            if (qAbs(e.cursorRect(end).top()) > 4 || e.toPlainText() != text)
                return false;
        }
        return true;
    }
    bool scrollSmoke() {
        show();
        auto count = qEnvironmentVariableIntValue("MYTED_SCROLL_LINES");
        if (!count)
            count = 300000;
        add({}, QString("let value = 123; // sample text\n").repeated(count), "scroll.rs");
        auto *e = current().editor;
        QApplication::processEvents();
        auto *bar = e->displayVerticalBar();
        if (!bar->isVisible() || bar->maximum() < 100)
            return false;
        int changes = 0;
        auto connection = connect(bar, &QScrollBar::valueChanged, this, [&] { ++changes; });
        QList<qint64> frames;
        QElapsedTimer clock;
        clock.start();
        bar->setSliderDown(true);
        auto *coalescer = bar->findChild<QTimer *>("mytedScrollFrame");
        if (!coalescer || coalescer->isActive())
            return false;
        int target = 0;
        for (int frame = 0; frame < 90; ++frame) {
            auto start = clock.nsecsElapsed();
            for (int j = 0; j < 12; ++j) {
                target = int(qint64(bar->maximum()) * (frame * 12 + j + 1) / 1100);
                bar->setSliderPosition(target);
            }
            QApplication::processEvents();
            frames.append((clock.nsecsElapsed() - start) / 1000);
            if (frames.last() < 16000)
                QThread::usleep(16000 - frames.last());
        }
        QThread::msleep(40);
        QApplication::processEvents();
        if (coalescer->isActive())
            return false;
        auto release = clock.nsecsElapsed();
        bar->setSliderDown(false);
        QApplication::processEvents();
        fprintf(stderr, "release %lld us\n", (clock.nsecsElapsed() - release) / 1000);
        disconnect(connection);
        std::sort(frames.begin(), frames.end());
        fprintf(stderr,
                "drag: %d lines, %d viewport changes, p50=%lld us p95=%lld us max=%lld us, final %d/%d\n",
                count, changes, frames[45], frames[85], frames.last(), bar->value(), target);
        if (bar->value() != target || changes < 10 || changes > 92 || !bar->hasTracking())
            return false;
        e->highlight->refresh();e->highlight->waitForHighlight();
        auto visible=e->cursorForPosition(QPoint(1,e->clippedRows().first+1)).block();if(visible.layout()->formats().isEmpty()){fprintf(stderr,"scroll syntax not applied visible=%d\n",visible.blockNumber());return false;}
        bar->setValue(0);QApplication::processEvents();const auto targetBlock=e->document()->findBlockByNumber(count/2);const int position=targetBlock.position();
        e->extra={{position,position+3},{position+6,position+6}};e->paintCursors();if(!e->extraSelections().isEmpty())return false;
        const auto middle=int(qint64(count/2)*bar->maximum()/qMax(1,e->verticalScrollBar()->maximum()));
        bar->setValue(middle);QApplication::processEvents();auto shown=e->extraSelections();if(shown.size()!=1||shown[0].cursor.selectionStart()!=position){fprintf(stderr,"scroll selection projection at native=%d middle=%d size=%lld\n",e->verticalScrollBar()->value(),middle,(long long)shown.size());return false;}
        bar->setValue(0);QApplication::processEvents();if(!e->extraSelections().isEmpty())return false;
        bar->setValue(middle);QApplication::processEvents();return e->extraSelections().size()==1;
    }
    bool manyLinesSmoke() {
        QElapsedTimer elapsed;
        elapsed.start();
        add({}, QString("let value = 123; // sample text\n").repeated(300000), "large.rs");
        fprintf(stderr, "300k lines load: %lld ms\n", (long long)elapsed.elapsed());
        auto *e = current().editor;
        if (e->document()->blockCount() != 300001 || !e->toPlainText().endsWith("sample text\n"))
            return false;
        show();
        QApplication::processEvents();
        fprintf(stderr, "300k shown: %lld ms\n", (long long)elapsed.elapsed());
        e->highlight->overrideLanguage = "Rust";
        auto block = e->document()->findBlockByNumber(290000);
        e->highlight->viewportAt(block.position());
        e->highlight->refresh();
        e->highlight->waitForHighlight();
        fprintf(stderr, "300k highlighted: %lld ms\n", (long long)elapsed.elapsed());
        return !block.layout()->formats().isEmpty();
    }
    bool viewportSyntaxSmoke() {
        show();
        add({}, (QString("let value = 123; // ") + QString(1000, 'a') + "\n").repeated(9000), "large.rs");
        auto *e = current().editor;
        e->highlight->overrideLanguage = "Rust";
        e->highlight->refresh();
        e->highlight->waitForHighlight();
        if (e->document()->characterCount() <= 8 * 1024 * 1024)
            return false;
        auto block = e->document()->findBlockByNumber(8800);
        e->highlight->viewportAt(block.position());
        e->highlight->refresh();
        e->highlight->waitForHighlight();
        if (block.layout()->formats().isEmpty())
            return false;
        e->highlight->overrideLanguage = "Plain Text";
        e->highlight->refresh();
        e->highlight->waitForHighlight();
        return block.layout()->formats().isEmpty() && e->highlight->language == "Plain Text";
    }
    bool longLineHighlightSmoke(){
        const QString pattern=QStringLiteral("INFO 😀 sample ");
        const QString text=pattern.repeated(9000);
        const int far=int(pattern.size()*6500);
        auto colorAt=[](Editor &e,int pos){
            const auto block=e.document()->findBlock(pos);
            if(!block.isValid()||!block.layout())return QColor();
            for(const auto &f:block.layout()->formats())if(f.start<=pos-block.position()&&pos-block.position()<f.start+f.length&&f.format.hasProperty(QTextFormat::ForegroundBrush))return f.format.foreground().color();
            return QColor();
        };
        for(bool wrapped:{false,true}){
            Editor e;e.resize(650,280);
            e.setLineWrapMode(wrapped?QPlainTextEdit::WidgetWidth:QPlainTextEdit::NoWrap);
            e.highlight->path="synthetic.log";e.setPlainText(text);e.show();QApplication::processEvents();
            e.moveCursor(QTextCursor::Start);e.ensureCursorVisible();QApplication::processEvents();
            e.highlight->setPresented(true);e.highlight->refresh();e.highlight->waitForHighlight();
            if(e.document()->blockCount()!=1||!colorAt(e,0).isValid()||colorAt(e,far).isValid()||e.highlight->language!="Log")return false;
            // Real native scrollbar signals (no manual viewportAt call).
            QTextCursor cursor(e.document());cursor.setPosition(far);e.setTextCursor(cursor);e.ensureCursorVisible();QApplication::processEvents();
            // Giant-line viewport work is coalesced after native scrollbar
            // geometry. The document's top margin remains visible in the
            // unwrapped case: a point hit there would incorrectly return 0.
            QApplication::processEvents();
            const int visible=e.highlightViewportStart();
            const auto *bar=wrapped?e.verticalScrollBar():e.horizontalScrollBar();
            if(bar->value()<=0||visible<32768||visible>=text.size()||e.document()->findBlock(visible).position()!=0||text.at(visible).isLowSurrogate()){fprintf(stderr,"LONG_LINE wrong native viewport wrapped=%d scroll=%d visible=%d\n",wrapped,bar->value(),visible);return false;}
            if(!wrapped){
                // Explicitly invalidate the actual visible Qt layout, just
                // as an accepted syntax result does, then hit it before
                // the event loop has had a chance to repaint/rebuild lines.
                auto *layout=e.document()->firstBlock().layout();
                const auto original=layout->formats();
                auto changed=original;
                QTextCharFormat probe;probe.setForeground(QColor(31,112,217));
                changed.append({far,1,probe});layout->setFormats(changed);
                const int invalidated=layout->lineCount();
                const int hit=e.highlightViewportStart();
                if(hit<32768||hit>=text.size()||text.at(hit).isLowSurrogate()||layout->lineCount()<=0){
                    fprintf(stderr,"LONG_LINE lazy relayout failed before=%d hit=%d after=%d\n",invalidated,hit,layout->lineCount());return false;
                }
                layout->setFormats(original);
                const int restored=e.highlightViewportStart();
                if(restored<32768||restored>=text.size()||text.at(restored).isLowSurrogate())return false;
                fprintf(stderr,"LONG_LINE_LAZY_LAYOUT PASS before=%d hit=%d restored=%d after=%d\n",invalidated,hit,restored,layout->lineCount());
            }
            e.highlight->waitForHighlight();QApplication::processEvents();
            if(!e.highlight->revisionStyled()||!colorAt(e,far).isValid()){fprintf(stderr,"LONG_LINE far syntax missing wrapped=%d far=%d visible=%d\n",wrapped,far,visible);return false;}
            e.highlight->path="synthetic.ini";e.highlight->refresh();e.highlight->waitForHighlight();
            if(e.highlight->language!="INI"){fprintf(stderr,"LONG_LINE stale path language wrapped=%d\n",wrapped);return false;}
            e.highlight->setPresented(false);
            if(e.highlight->visualTimerActive())return false;
        }
        {
            // All three rows fit in the physical viewport. A short first
            // row cannot stand in for the horizontally distant giant rows,
            // and one giant's window must not erase the other's formats.
            Editor e;e.resize(650,280);e.setLineWrapMode(QPlainTextEdit::NoWrap);
            const QString header="short header\n";
            e.highlight->path="synthetic.log";e.setPlainText(header+text+"\n"+text);
            e.show();QApplication::processEvents();
            e.highlight->setPresented(true);e.highlight->refresh();e.highlight->waitForHighlight();
            const int firstFar=header.size()+far,secondFar=header.size()+text.size()+1+far;
            if(colorAt(e,firstFar).isValid()||colorAt(e,secondFar).isValid())return false;
            QTextCursor cursor(e.document());cursor.setPosition(firstFar);e.setTextCursor(cursor);e.ensureCursorVisible();
            QApplication::processEvents();QApplication::processEvents();
            std::array<int,4> positions{};
            const int count=e.highlightViewportPositions(positions);
            if(count!=3||positions[0]!=0||positions[1]<32768||
               positions[2]<header.size()+text.size()+32768){
                fprintf(stderr,"MULTI_GIANT wrong visible geometry count=%d anchors=%d,%d,%d\n",count,positions[0],positions[1],positions[2]);return false;
            }
            e.highlight->waitForHighlight();QApplication::processEvents();
            if(!e.highlight->revisionStyled()||e.highlight->multiViewportUnits()<=0||
               e.highlight->multiViewportUnits()>32768||!colorAt(e,firstFar).isValid()||!colorAt(e,secondFar).isValid()){
                fprintf(stderr,"MULTI_GIANT missing independent far syntax\n");return false;
            }
            // Shift both distant absolute positions without moving the
            // horizontal scrollbar; dispatch must recalculate its slices.
            const auto firstColor=colorAt(e,firstFar),secondColor=colorAt(e,secondFar);
            QTextCursor edit(e.document());edit.setPosition(0);edit.insertText("x");
            e.highlight->waitForHighlight();QApplication::processEvents();
            if(!e.highlight->revisionStyled()||colorAt(e,firstFar+1)!=firstColor||
               colorAt(e,secondFar+1)!=secondColor)return false;
            fprintf(stderr,"MULTI_GIANT_HIGHLIGHT PASS short first row, two distant visible giant rows and shifted positions\n");
        }
        {
            // Extensionless data: the first 32K consist only of a plain
            // header and padding. Distant visible slices identify Log from
            // actual text; an earlier Plain Text result must not lock them.
            Editor e;e.resize(650,280);e.setLineWrapMode(QPlainTextEdit::NoWrap);
            const QString header="ordinary header\n",padding(40000,QChar('x'));
            const QString giant=padding+text;
            e.highlight->path="synthetic";e.setPlainText(header+giant+"\n"+giant);
            e.show();QApplication::processEvents();e.highlight->setPresented(true);
            e.highlight->refresh();e.highlight->waitForHighlight();
            if(e.highlight->language!="Plain Text")return false;
            const int firstFar=header.size()+padding.size()+far,secondFar=header.size()+giant.size()+1+padding.size()+far;
            QTextCursor cursor(e.document());cursor.setPosition(firstFar);e.setTextCursor(cursor);e.ensureCursorVisible();
            QApplication::processEvents();QApplication::processEvents();
            e.highlight->waitForHighlight();QApplication::processEvents();
            if(e.highlight->language!="Log"||!e.highlight->revisionStyled()||
               !colorAt(e,firstFar).isValid()||!colorAt(e,secondFar).isValid()){
                fprintf(stderr,"MULTI_GIANT extensionless distant auto detection failed\n");return false;
            }
            // Explicit Plain Text remains authoritative for every slice.
            e.highlight->overrideLanguage="Plain Text";e.highlight->refresh();e.highlight->waitForHighlight();
            if(e.highlight->language!="Plain Text"||colorAt(e,firstFar).isValid()||
               colorAt(e,secondFar).isValid())return false;
            fprintf(stderr,"MULTI_GIANT_AUTO_LANGUAGE PASS plain initial slice, later detected Log, explicit Plain Text\n");
        }
        fprintf(stderr,"LONG_LINE_HIGHLIGHT PASS wrapped and horizontal native scrolling, UTF16, bounded ranges, source language\n");return true;
    }
    bool syntaxSmoke() {
        show();
        add({}, "{\n  \"name\": \"value\",\n  \"count\": 42\n}", "Scratch");
        auto *e = current().editor;
        e->highlight->refresh();
        e->highlight->waitForHighlight();
        QApplication::processEvents();
        if (e->highlight->language != "JSON" ||
            e->document()->findBlockByNumber(1).layout()->formats().isEmpty())
            return false;
        if (qEnvironmentVariableIsSet("MYTED_SYNTAX_SCREENSHOT"))
            grab().save(qEnvironmentVariable("MYTED_SYNTAX_SCREENSHOT"));
        return true;
    }
    bool historyGraphSmoke() {
        Editor syntax;
        syntax.highlight->overrideLanguage = "Rust";
        syntax.setPlainText("let first = 1;\nlet middle = 2;\nlet last = 3;");
        syntax.highlight->refresh();
        syntax.highlight->waitForHighlight();
        auto first = syntax.document()->firstBlock();
        auto last = syntax.document()->lastBlock();
        auto firstFormats = first.layout()->formats(), lastFormats = last.layout()->formats();
        if (firstFormats.isEmpty() || lastFormats.isEmpty())
            return false;
        QTextCursor edit(syntax.document()->findBlockByNumber(1));
        edit.insertText("// ");
        auto changed = syntax.toPlainText();
        syntax.undo();
        if (syntax.toPlainText() != "let first = 1;\nlet middle = 2;\nlet last = 3;" ||
            syntax.document()->firstBlock().layout()->formats() != firstFormats ||
            syntax.document()->lastBlock().layout()->formats() != lastFormats)
            return false;
        syntax.redo();
        if (syntax.toPlainText() != changed ||
            syntax.document()->firstBlock().layout()->formats() != firstFormats ||
            syntax.document()->lastBlock().layout()->formats() != lastFormats)
            return false;
        show();
        add({}, "Initial text", "History test");
        auto *e = current().editor;
        e->moveCursor(QTextCursor::End);
        e->insertPlainText(" A");
        e->undo();
        e->moveCursor(QTextCursor::End);
        e->insertPlainText(" B");
        auto *dock = qobject_cast<QDockWidget *>(historyGraph->parentWidget());
        if (!dock)
            return false;
        e->showHistory(dock, historyGraph);
        QApplication::processEvents();
        if (qEnvironmentVariableIsSet("MYTED_HISTORY_SCREENSHOT"))
            grab().save(qEnvironmentVariable("MYTED_HISTORY_SCREENSHOT"));
        if(historyGraph->count()!=3||historyGraph->parentRow(1)!=0||historyGraph->parentRow(2)!=0||historyGraph->hit(historyGraph->viewportPoint(1))!=1)return false;
        auto at=historyGraph->viewportPoint(1);QMouseEvent jump(QEvent::MouseButtonDblClick,at,at,Qt::LeftButton,Qt::LeftButton,Qt::NoModifier);QApplication::sendEvent(historyGraph->viewport(),&jump);
        if(e->toPlainText()!="Initial text A")return false;
        // Leave the dock logically open while the window is hidden. Neither
        // a hidden edit nor a current-tab change may import presentation
        // rows; the latest active tab catches up once actually exposed.
        const auto imports=historyGraph->rowsImported(),refreshes=historyGraph->refreshCount();
        hide();QApplication::processEvents();
        e->moveCursor(QTextCursor::End);e->insertPlainText(" hidden");
        add({}, "Second root", "Hidden history tab");
        auto *second=current().editor;
        second->moveCursor(QTextCursor::End);second->insertPlainText(" updated");
        QApplication::processEvents();
        if(historyGraph->rowsImported()!=imports||historyGraph->refreshCount()!=refreshes||
           historyRefresh->isActive()||!historyDeferred){
            fprintf(stderr,"HISTORY_EXPOSURE hidden mutation/tab change refreshed graph\n");return false;
        }
        show();
        QElapsedTimer exposure;exposure.start();
        while(exposure.elapsed()<1000&&(!historyExposed()||historyDeferred||historyGraph->count()!=2)){
            QApplication::processEvents();QThread::msleep(1);
        }
        if(!historyExposed()||historyDeferred||historyGraph->count()!=2||
           historyGraph->activeRevision()!=1||historyGraph->rowsImported()!=imports+2||
           historyRefresh->isActive()){
            fprintf(stderr,"HISTORY_EXPOSURE graph did not catch up exactly once\n");return false;
        }
        dock->hide();if(historyGraph->count()!=0||historyRefresh->isActive())return false;
        fprintf(stderr,"HISTORY_EXPOSURE PASS hidden mutation/tab change, exposed catchup and dock release\n");
        return true;
    }
    bool literalSearchPerfSmoke(){
        const QString text=QString("alpha beta gamma Delta 1234567890 ").repeated(300000);
        const Search re("Delta",false,true,false);
        auto baseline=[&](Search::Mode mode){
            SearchResult result;
            auto source=text.toUtf8(),query=re.pattern.toUtf8();
            search_run({source.constData(),size_t(source.size())},{query.constData(),size_t(query.size())},
                2,mode,0,0,{nullptr,0},&result,[](void *ctx,int count,const int *ranges,size_t n,const char *,size_t){
                    auto &out=*static_cast<SearchResult*>(ctx);out.count=count;
                    if(n)out.ranges=QList<int>(ranges,ranges+n);
                });
            return result;
        };
        for(auto mode:{Search::Count,Search::Next,Search::Previous,Search::All}){
            QList<qint64> before,after;
            for(int i=0;i<5;++i){
                QElapsedTimer t;t.start();auto old=baseline(mode);before.append(t.nsecsElapsed()/1000);
                t.restart();auto now=re.run(text,mode);after.append(t.nsecsElapsed()/1000);
                if(old.count!=now.count||old.ranges!=now.ranges)return false;
            }
            std::sort(before.begin(),before.end());std::sort(after.begin(),after.end());
            fprintf(stderr,"Literal search mode %d: old %lld us, direct UTF16 %lld us on %lld units\n",int(mode),(long long)before[2],(long long)after[2],(long long)text.size());
        }
        // Measure the actual editor path too: the previous synchronous search
        // copied the retained UTF16 history into a QString before searching.
        show();add({},text.left(2*1024*1024),"Search borrow benchmark");
        auto *editor=current().editor;
        QList<qint64> copy,borrow;
        for(int i=0;i<9;++i){
            QElapsedTimer t;t.start();auto old=re.run(editor->searchSnapshot(),Search::Next);copy.append(t.nsecsElapsed()/1000);
            t.restart();auto now=editor->searchCurrent(re,Search::Next);borrow.append(t.nsecsElapsed()/1000);
            if(old.count!=now.count||old.ranges!=now.ranges)return false;
        }
        std::sort(copy.begin(),copy.end());std::sort(borrow.begin(),borrow.end());
        fprintf(stderr,"Actual editor next match: snapshot %lld us, borrowed %lld us\n",(long long)copy[4],(long long)borrow[4]);
        // Malformed Qt UTF16 retains the conversion path's exact results.
        for(auto malformed:{QString("Delta")+QChar(0xd800),QString(QChar(0xd800))+QString("Delta"),QString(QChar(0xdc00))+QString("?")}){
            for(auto query:{QString("Delta"),QString("?"),QString(QChar(0xd800))}){
                const Search literal(query,false,true,false);
                for(auto mode:{Search::Count,Search::Next,Search::Previous,Search::All}){
                    auto source=malformed.toUtf8(),pat=query.toUtf8();SearchResult old;
                    search_run({source.constData(),size_t(source.size())},{pat.constData(),size_t(pat.size())},2,mode,0,0,{nullptr,0},&old,[](void *ctx,int count,const int *ranges,size_t n,const char *,size_t){auto &r=*static_cast<SearchResult*>(ctx);r.count=count;if(n)r.ranges=QList<int>(ranges,ranges+n);});
                    auto now=literal.run(malformed,mode);if(old.count!=now.count||old.ranges!=now.ranges)return false;
                }
            }
        }
        return true;
    }
    bool metadataCheckpointSmoke(){
        const auto stateRoot=qEnvironmentVariable("XDG_STATE_HOME");
        if(stateRoot.isEmpty())return false;
        const auto base=QDir(stateRoot).filePath("myted/session.json");
        auto statPath=[&](struct stat &s){return ::stat(QFile::encodeName(base).constData(),&s)==0;};
        auto same=[](const struct stat&a,const struct stat&b) {
            return a.st_dev==b.st_dev&&a.st_ino==b.st_ino&&a.st_size==b.st_size&&
                   a.st_mtim.tv_sec==b.st_mtim.tv_sec&&a.st_mtim.tv_nsec==b.st_mtim.tv_nsec;
        };
        show();
        add({},"second","Other tab");
        add({},"one two three","Metadata checkpoint");
        if(!persist())return false;
        const auto active=stack->currentIndex();
        struct stat before{},unchanged{},after{};
        if(!statPath(before))return false;
        preference("lineNumbers",prefs.lineNumbers);
        setSyntaxOverride(current().editor->highlight->overrideLanguage);
        if(!renameScratch(active," Metadata checkpoint ")||timer.isActive()||!statPath(unchanged)||!same(before,unchanged))return false;
        const auto beforeZoom=prefs.fontSize;
        const bool larger=beforeZoom<20;
        preference(larger?"larger":"smaller");
        preference(larger?"larger":"smaller");
        if(prefs.fontSize!=beforeZoom+(larger?2:-2)||contentPending||!timer.isActive()||timer.remainingTime()<1000||
           !statPath(unchanged)||!same(before,unchanged))return false;
        // Existing-tab switching should reset only metadata debounce, not
        // admit content-rate recovery writes or block the GUI.
        tabs->setCurrentIndex(active-1);
        tabs->setCurrentIndex(active);
        if(contentPending||!timer.isActive()||timer.remainingTime()<1000||!statPath(unchanged)||!same(before,unchanged))return false;
        QDeadlineTimer deadline(5000);
        while((timer.isActive()||writePoll.isActive())&&!deadline.hasExpired()){
            QApplication::processEvents();QThread::msleep(2);
        }
        QFile saved(base);
        if(timer.isActive()||writePoll.isActive()||!statPath(after)||same(before,after)||!saved.open(QIODevice::ReadOnly))return false;
        const auto committed=QJsonDocument::fromJson(saved.readAll()).object();
        if(committed["fontSize"].toInt()!=prefs.fontSize||committed["active"].toInt()!=active)return false;
        auto *e=current().editor;for(int i=0;i<20;++i){e->moveCursor(i%2?QTextCursor::Start:QTextCursor::End);}
        if(contentPending||!timer.isActive()||timer.remainingTime()<1000)return false;
        e->insertPlainText(" edit");if(!contentPending||timer.remainingTime()>275)return false;
        e->moveCursor(QTextCursor::Start);if(timer.remainingTime()>275)return false;
        tabs->setCurrentIndex(active-1);
        if(!contentPending||timer.remainingTime()>275)return false;
        tabs->setCurrentIndex(active);
        if(!persist()||timer.isActive()||contentPending)return false;
        fprintf(stderr,"MYTED_METADATA_WRITE_COALESCING_PASS\n");
        return true;
    }
    bool recoveryWritePerf() {
        const bool small=qEnvironmentVariableIsSet("MYTED_RECOVERY_WRITE_SMALL");
        const int units=small?512:16*1024*1024;
        const int edits=small?256:512;
        QTemporaryDir dir;
        const auto stateRoot=qEnvironmentVariable("XDG_STATE_HOME");
        if(!dir.isValid()||stateRoot.isEmpty())return false;
        const auto path=dir.filePath("write-budget.txt");
        QString initial=QStringLiteral("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\n").repeated((units+64)/65);
        initial.truncate(units);
        const auto originalBytes=initial.toUtf8();
        QFile file(path);
        if(!file.open(QIODevice::WriteOnly)||file.write(originalBytes)!=originalBytes.size())return false;
        file.close();
        auto statPath=[](const QString &p,struct stat &s){return ::stat(QFile::encodeName(p).constData(),&s)==0;};
        auto sameVersion=[](const struct stat &a,const struct stat &b) {
            return a.st_dev==b.st_dev&&a.st_ino==b.st_ino&&a.st_size==b.st_size&&
                   a.st_mtim.tv_sec==b.st_mtim.tv_sec&&a.st_mtim.tv_nsec==b.st_mtim.tv_nsec;
        };
        auto processBytes=[]() -> quint64 {
            QFile f("/proc/self/io");
            if(!f.open(QIODevice::ReadOnly))return 0;
            for(const auto &line:f.readAll().split('\n'))
                if(line.startsWith("write_bytes:"))return line.mid(12).trimmed().toULongLong();
            return 0;
        };
        struct stat sourceBefore{},sourceAfter{};
        if(!statPath(path,sourceBefore))return false;
        show();openPath(path);
        auto *editor=current().editor;
        if(current().largeSize||editor->toPlainText()!=initial)return false;
        editor->moveCursor(QTextCursor::End);
        editor->insertAll("A");editor->insertAll("B");editor->undo();editor->insertAll("C");
        QString expected=initial+QStringLiteral("AC");
        if(editor->document()->toPlainText()!=expected||editor->toPlainText()!=expected)return false;
        add({},"small","Budget second tab",true);
        auto *second=current().editor;
        QString secondExpected="small";
        second->moveCursor(QTextCursor::End);
        if(!persist())return false;
        const auto base=QDir(stateRoot).filePath("myted/session.json");
        const auto patch=QDir(stateRoot).filePath("myted/session.patch");
        struct stat basePrevious{},patchPrevious{};
        if(!statPath(base,basePrevious))return false;
        bool patchExisted=statPath(patch,patchPrevious);
        const auto firstBaseBytes=quint64(basePrevious.st_size);
        const auto ioBefore=processBytes();
        quint64 committed=0,peakPatch=0;
        int fullWrites=0,patchWrites=0,firstFull=-1;
        QList<qint64> guiTimes,writerTimes;
        for(int step=1;step<=edits;++step) {
            editor->insertAll("x");expected.append(QChar('x'));
            if(step%16==0){second->insertAll("y");secondExpected.append(QChar('y'));}
            // Touch a revision in the persisted prefix, then return to the
            // typing branch. Its cursor/preferred update must survive a patch.
            if(step==edits/2) {
                editor->jumpHistory(1);
                editor->moveCursor(QTextCursor::Start);
                editor->jumpHistory(3+step);
            }
            if(step==3*edits/4) {
                editor->jumpHistory(3+step-16);
                expected.chop(16);
                editor->moveCursor(QTextCursor::End);
                editor->insertAll("z");expected.append(QChar('z'));
            }
            if(step%4!=0)continue;
            QElapsedTimer elapsed;elapsed.start();
            if(!persist(true))return false;
            guiTimes.append(elapsed.nsecsElapsed()/1000);
            QDeadlineTimer deadline(15000);
            int result=1;
            while(result==1&&!deadline.hasExpired()) {
                result=workspace_poll(model.get());
                if(result==1)QThread::msleep(1);
            }
            writePoll.stop();
            if(result!=0)return false;
            writerTimes.append(elapsed.nsecsElapsed()/1000);
            struct stat baseNow{},patchNow{};
            if(!statPath(base,baseNow))return false;
            const bool patchExists=statPath(patch,patchNow);
            if(!sameVersion(basePrevious,baseNow)) {
                if(patchExists)return false;
                ++fullWrites;
                if(firstFull<0)firstFull=step;
                committed+=quint64(baseNow.st_size);
            } else {
                if(!patchExists||(patchExisted&&sameVersion(patchPrevious,patchNow)))return false;
                ++patchWrites;
                committed+=quint64(patchNow.st_size);
                peakPatch=qMax(peakPatch,quint64(patchNow.st_size));
            }
            basePrevious=baseNow;patchPrevious=patchNow;patchExisted=patchExists;
        }
        const auto ioAfter=processBytes();
        if(!statPath(path,sourceAfter)||!sameVersion(sourceBefore,sourceAfter)||
           !file.open(QIODevice::ReadOnly)||file.readAll()!=originalBytes)return false;
        file.close();
        if(editor->toPlainText()!=expected||editor->document()->toPlainText()!=expected||
           second->toPlainText()!=secondExpected||second->document()->toPlainText()!=secondExpected)return false;
        const auto tree=editor->historyJson(),secondTree=second->historyJson();
        if(tree["nodes"].toArray().size()!=edits+5)return false;
        auto summary=[](QList<qint64> values,int percentile) {
            std::sort(values.begin(),values.end());
            return values.at(qMin(values.size()-1,values.size()*percentile/100));
        };
        fprintf(stderr,"recovery %s %d edits %d full/%d patch first_full=%d base=%llu committed=%llu peak_patch=%llu proc_write_bytes=%llu GUI_p50/p95/max=%lld/%lld/%lld us writer_p50/p95/max=%lld/%lld/%lld us\n",
            small?"small":"large",edits,fullWrites,patchWrites,firstFull,(unsigned long long)firstBaseBytes,
            (unsigned long long)committed,(unsigned long long)peakPatch,(unsigned long long)(ioAfter>=ioBefore?ioAfter-ioBefore:0),
            (long long)summary(guiTimes,50),(long long)summary(guiTimes,95),(long long)summary(guiTimes,100),
            (long long)summary(writerTimes,50),(long long)summary(writerTimes,95),(long long)summary(writerTimes,100));
        // The same real startup replay must restore the dirty source and
        // second tab, all branches, and pre-checkpoint cursor changes.
        QtChecks resumed;
        Editor *restored=nullptr,*restoredSecond=nullptr;
        for(auto &doc:resumed.docs) {
            if(doc.path==QFileInfo(path).canonicalFilePath())restored=doc.editor;
            if(doc.name=="Budget second tab")restoredSecond=doc.editor;
        }
        if(!restored||!restoredSecond||!restored->document()->isModified()||
           restored->document()->toPlainText()!=expected||restored->toPlainText()!=expected||
           restoredSecond->toPlainText()!=secondExpected||restored->historyJson()!=tree||
           restoredSecond->historyJson()!=secondTree)return false;
        for(int target:{1,2,3,tree["current"].toInt()}) {
            restored->jumpHistory(target);
            const auto wanted=target==1?initial+"A":target==2?initial+"AB":target==3?initial+"AC":expected;
            if(restored->document()->toPlainText()!=wanted||restored->toPlainText()!=wanted||
               (target==1&&restored->textCursor().position()!=0))return false;
        }
        resumed.timer.stop();resumed.writePoll.stop();timer.stop();
        return true;
    }
    bool graphTopologyPerf() {
        // Fixed timestamps and identical public native history/graph calls
        // make the fixture bit-comparable across C++ and Rust graph owners.
        std::unique_ptr<void,decltype(&history_free)> model(history_new(),history_free);
        QObject owner;
        const int cursors[2]={0,0};
        constexpr int revisions=10000;
        constexpr auto stamp="2026-12-23T12:34:56Z";
        auto record=[&](ushort ch,int pos){return history_record(model.get(),&ch,1,pos,pos<0?0:1,1,stamp,cursors,1);};
        auto jump=[&](int index){
            HistoryJump result{};
            if(!history_jump(model.get(),index,cursors,1,nullptr,0,&result))return false;
            take(result.state);return true;
        };
        if(!record('A',-1))return false;
        for(int i=0;i<revisions;++i)if(!record(i%2?'A':'B',0))return false;
        if(!jump(0)||!record('C',0)||!jump(revisions/2)||!record('D',0))return false;
        history_saved(model.get());
        HistoryGraph graph;
        graph.resize(420,500);
        graph.show();QApplication::processEvents();
        const auto font=QFontDatabase::systemFont(QFontDatabase::FixedFont);
        const auto colors=graph.palette();
        auto allocated=[](){const auto m=mallinfo2();return quint64(m.uordblks)+quint64(m.hblkhd);};
        auto sync=[&](){graph.sync(&owner,1,model.get(),font,colors,true);};
        QElapsedTimer clock;const auto empty=allocated();clock.start();sync();QApplication::processEvents();
        auto build=clock.nsecsElapsed()/1000;const auto populated=allocated();
        const int last=revisions+2;
        if(graph.count()!=size_t(last+1)||graph.activeRevision()!=last||graph.savedRevision()!=last||
           graph.parentRow(0)!=-1||graph.parentRow(revisions+1)!=0||graph.parentRow(last)!=revisions/2||
           graph.worldPoint(revisions+1).x()!=graph.worldPoint(0).x()+20||
           graph.worldPoint(last).x()!=graph.worldPoint(0).x()+40||
           graph.rowLabel(last)!=QString::number(last)+"   12:34:56  saved")return false;
        for(int i=1;i<=revisions;++i)if(graph.parentRow(i)!=i-1||graph.worldPoint(i).x()!=graph.worldPoint(0).x())return false;
        auto *bar=graph.verticalScrollBar();
        const auto imports=graph.rowsImported(),refresh=graph.refreshCount(),paints=graph.paintCount();
        auto noopBytes=allocated();clock.restart();for(int i=0;i<100000;++i)sync();
        const auto noop=clock.nsecsElapsed()/1000;
        QApplication::processEvents();const auto noopAfter=allocated();
        if(graph.rowsImported()!=imports||graph.refreshCount()!=refresh||graph.paintCount()!=paints)return false;
        QList<qint64> samples;samples.reserve(240);
        quint64 crossing=0;
        const auto scrollBefore=allocated();
        for(int i=0;i<240;++i){
            auto start=clock.nsecsElapsed();
            graph.resize(230+(i%20)*12,500);
            bar->setValue(int(qint64(bar->maximum())*(i*37%240)/239));
            QApplication::processEvents();samples.append((clock.nsecsElapsed()-start)/1000);
            if(graph.paintedRows()>graph.viewport()->height()/29+6)return false;
            crossing+=graph.crossingEdges();
        }
        const auto scrollAfter=allocated();
        if(!crossing||graph.rowsImported()!=imports||graph.refreshCount()!=refresh)return false;
        // Capture exact viewport pixels outside the timed loop. Includes
        // crossing edges, markers, saved/current labels and clipping.
        QCryptographicHash pixels(QCryptographicHash::Sha256);
        graph.resize(420,500);
        for(int part:{0,1,2,3,4,5}){
            bar->setValue(int(qint64(bar->maximum())*part/5));graph.viewport()->update();
            QApplication::processEvents();
            const auto image=graph.viewport()->grab().toImage().convertToFormat(QImage::Format_ARGB32);
            for(int y=0;y<image.height();++y)pixels.addData(QByteArrayView(reinterpret_cast<const char*>(image.constScanLine(y)),image.width()*4));
        }
        if(!jump(revisions/2)||!record('E',0))return false;
        sync();QApplication::processEvents();
        if(graph.rowsImported()!=imports+1||graph.parentRow(last+1)!=revisions/2||
           graph.savedRevision()!=last||graph.activeRevision()!=last+1||
           graph.hit(graph.viewportPoint(last+1))!=last+1)return false;
        if(!jump(0))return false;
        sync();QApplication::processEvents();
        if(graph.rowsImported()!=imports+1||graph.activeRevision()!=0||graph.savedRevision()!=last)return false;
        int activated=-1;graph.activate=[&](int i){activated=i;};
        const auto at=graph.viewportPoint(0);
        QMouseEvent click(QEvent::MouseButtonDblClick,at,at,Qt::LeftButton,Qt::LeftButton,Qt::NoModifier);
        QApplication::sendEvent(graph.viewport(),&click);
        if(activated!=0)return false;
        graph.clear();QApplication::processEvents();const auto cleared=allocated();
        if(graph.count()!=0||graph.activeRevision()!=-1||graph.savedRevision()!=-1||graph.hit(at)!=-1)return false;
        std::sort(samples.begin(),samples.end());
        fprintf(stderr,"Graph topology %d rows build=%lldus noops100k=%lldus scroll+resize p50/p95/max=%lld/%lld/%lldus crossing=%llu heap empty/populated/cleared=%llu/%llu/%llu noop=%llu/%llu scroll=%llu/%llu pixels=%s\n",
            last+1,(long long)build,(long long)noop,(long long)samples[120],(long long)samples[228],(long long)samples.last(),
            (unsigned long long)crossing,(unsigned long long)empty,(unsigned long long)populated,(unsigned long long)cleared,
            (unsigned long long)noopBytes,(unsigned long long)noopAfter,(unsigned long long)scrollBefore,(unsigned long long)scrollAfter,
            pixels.result().toHex().constData());
        return true;
    }
    bool rootSeedSmoke() {
        Editor e;e.highlight->overrideLanguage="Plain Text";
        const auto cases=QList<QString>{QString(),QStringLiteral("one\r\ntwo\rthree\n"),
            QStringLiteral("first\u2028second\u2029third\u00a0fourth"),
            QStringLiteral("😀 e\u0301 \u4e00\n"),
            QString::fromUtf16(u"embedded\0null",13)};
        auto raw=[](const Editor &ed){auto v=ed.document()->toRawText();v.replace(QChar::ParagraphSeparator,'\n');return v;};
        auto equalHistory=[&](Editor &ed,const QString &expected){
            size_t n=0;const auto *data=history_text(ed.view().history,&n);
            return n==size_t(expected.size())&&(n==0||std::memcmp(data,expected.utf16(),n*sizeof(ushort))==0);
        };
        for(const auto &input:cases){
            e.setPlainText(input);
            auto initial=raw(e);
            if(!equalHistory(e,initial)||e.historyJson()["nodes"].toArray().size()!=1)return false;
            e.markSaved();e.moveCursor(QTextCursor::End);e.insertPlainText("A😀");
            auto first=raw(e);
            if(!equalHistory(e,first)||!e.document()->isModified())return false;
            e.undo();if(raw(e)!=initial||!equalHistory(e,initial)||e.document()->isModified())return false;
            e.moveCursor(QTextCursor::End);e.insertPlainText("B");
            auto second=raw(e);
            if(!equalHistory(e,second))return false;
            auto tree=e.historyJson();
            if(tree["nodes"].toArray().size()!=3)return false;
            Editor restored;restored.highlight->overrideLanguage="Plain Text";
            restored.setPlainText(second);restored.loadHistory(tree);
            restored.jumpHistory(1);if(raw(restored)!=first||!equalHistory(restored,first))return false;
            restored.jumpHistory(2);if(raw(restored)!=second||!equalHistory(restored,second))return false;
            restored.undo();if(raw(restored)!=initial||!equalHistory(restored,initial))return false;
        }
        fprintf(stderr,"ROOT_SEED_SMOKE normalized root/edit/undo/branch/recovery PASS\n");return true;
    }
    bool historyPerfSmoke() {
        show();add({},"A","History perf");auto *e=current().editor;e->highlight->overrideLanguage="Plain Text";
        constexpr int revisions=10000;QTextCursor c(e->document());
        for(int i=0;i<revisions;++i){c.select(QTextCursor::Document);c.insertText(i%2?"A":"B");}
        e->jumpHistory(0);c=QTextCursor(e->document());c.select(QTextCursor::Document);c.insertText("branch");
        auto *dock=qobject_cast<QDockWidget*>(historyGraph->parentWidget());if(!dock)return false;
        QElapsedTimer clock;clock.start();e->showHistory(dock,historyGraph);QApplication::processEvents();const auto buildUs=clock.nsecsElapsed()/1000;
        if(historyGraph->count()!=revisions+2||historyGraph->parentRow(revisions+1)!=0)return false;
        const auto imports=historyGraph->rowsImported(),refresh=historyGraph->refreshCount();QList<qint64> steps;
        auto *bar=historyGraph->verticalScrollBar();
        for(int i=0;i<120;++i){const auto start=clock.nsecsElapsed();bar->setValue(int(qint64(bar->maximum())*(i*37%120)/119));resizeDocks({dock},{230+(i%20)*12},Qt::Horizontal);QApplication::processEvents();steps.append((clock.nsecsElapsed()-start)/1000);if(historyGraph->paintedRows()>historyGraph->viewport()->height()/29+6)return false;}
        bar->setValue(bar->maximum()/2);historyGraph->viewport()->update();QApplication::processEvents();if(historyGraph->crossingEdges()<1)return false;
        if(imports!=historyGraph->rowsImported()||refresh!=historyGraph->refreshCount()||historyRefresh->isActive())return false;
        std::sort(steps.begin(),steps.end());fprintf(stderr,"History %zu revisions: build %lld us, resize+scroll p50=%lld us p95=%lld us max=%lld us, visible rows=%d edges=%d crossing=%d; no graph rebuild\n",historyGraph->count(),(long long)buildUs,(long long)steps[60],(long long)steps[114],(long long)steps.last(),historyGraph->paintedRows(),historyGraph->paintedEdges(),historyGraph->crossingEdges());
        // Baseline uses the previous scene structure and identical node set.
        QGraphicsScene scene;QGraphicsView old(&scene);old.resize(420,500);old.setRenderHint(QPainter::Antialiasing);old.setAlignment(Qt::AlignTop|Qt::AlignLeft);clock.restart();
        for(int i=0;i<int(historyGraph->count());++i){int parent=historyGraph->parentRow(i);if(parent>=0){auto a=historyGraph->worldPoint(parent),b=historyGraph->worldPoint(i);QPainterPath path(a);path.cubicTo(a.x(),b.y()-12,b.x(),a.y()+12,b.x(),b.y());scene.addPath(path,QPen(QColor("#8293a5"),1.5));}}
        for(int i=0;i<int(historyGraph->count());++i){auto pt=historyGraph->worldPoint(i);QPainterPath marker;marker.addRoundedRect(QRectF(-4,-4,8,8),1.5,1.5);auto *item=scene.addPath(marker,QPen(Qt::NoPen),palette().midlight());item->setPos(pt);auto *label=scene.addSimpleText(historyGraph->rowLabel(i));label->setFont(e->font());label->setPos(historyGraph->labelsLeft(),pt.y()-label->boundingRect().height()/2);}
        scene.setSceneRect(scene.itemsBoundingRect().adjusted(-8,-8,8,8));old.show();QApplication::processEvents();const auto oldBuild=clock.nsecsElapsed()/1000;
        QList<qint64> before;auto *ob=old.verticalScrollBar();for(int i=0;i<120;++i){const auto start=clock.nsecsElapsed();ob->setValue(int(qint64(ob->maximum())*(i*37%120)/119));old.resize(230+(i%20)*12,500);QApplication::processEvents();before.append((clock.nsecsElapsed()-start)/1000);}
        std::sort(before.begin(),before.end());fprintf(stderr,"Old per-node scene %lld items: build %lld us, resize+scroll p50=%lld us p95=%lld us max=%lld us\n",(long long)scene.items().size(),(long long)oldBuild,(long long)before[60],(long long)before[114],(long long)before.last());
        old.hide();HistoryGraph trial;trial.resize(420,500);clock.restart();e->showHistory(&trial,&trial);QApplication::processEvents();auto trialBuild=clock.nsecsElapsed()/1000;QList<qint64> after;
        auto *tb=trial.verticalScrollBar();for(int i=0;i<120;++i){const auto start=clock.nsecsElapsed();tb->setValue(int(qint64(tb->maximum())*(i*37%120)/119));trial.resize(230+(i%20)*12,500);QApplication::processEvents();after.append((clock.nsecsElapsed()-start)/1000);}
        std::sort(after.begin(),after.end());fprintf(stderr,"Virtual standalone: build %lld us, resize+scroll p50=%lld us p95=%lld us max=%lld us\n",(long long)trialBuild,(long long)after[60],(long long)after[114],(long long)after.last());
        dock->hide();return historyGraph->count()==0&&!historyRefresh->isActive();
    }
    bool searchPanelSmoke() {
        show();
        add({}, "cat dog cat", "Search test");
        findReplace(true);
        if (!searchPanel->isVisible() || !replaceRow->isVisible() || QApplication::activeModalWidget())
            return false;
        findField->setText("dog");
        countSearch();
        findField->setText("cat");
        replaceField->setText("fox");
        countSearch();
        QElapsedTimer wait;
        wait.start();
        while (searchMessage->text() != "2 matches" && wait.elapsed() < 2000) {
            QApplication::processEvents();
            QThread::msleep(1);
        }
        if (searchMessage->text() != "2 matches")
            return false;
        if (qEnvironmentVariableIsSet("MYTED_SEARCH_SCREENSHOT")) {
            QApplication::processEvents();
            grab().save(qEnvironmentVariable("MYTED_SEARCH_SCREENSHOT"));
        }
        for (auto *b : replaceRow->findChildren<QPushButton *>())
            if (b->text() == "Replace all")
                b->click();
        if (current().editor->toPlainText() != "fox dog fox")
            return false;
        findField->setText("fox");
        selectButton->click();
        if (searchPanel->isVisible() || current().editor->extra.size() != 1)
            return false;
        findReplace(false);
        if (replaceRow->isVisible())
            return false;
        closeSearch();
        return !searchPanel->isVisible();
    }
    bool pageHistorySmoke() {
        QTemporaryFile f;
        if (!f.open())
            return false;
        QByteArray chunk(1024 * 1024, 'a');
        for (int i = 0; i < 33; ++i)
            if (f.write(chunk) != chunk.size())
                return false;
        f.flush();
        openPath(f.fileName());
        auto &d = current();
        if (!enablePageEdit(d))
            return false;
        auto c = d.editor->textCursor();
        c.setPosition(0);
        c.setPosition(1, QTextCursor::KeepAnchor);
        c.insertText("X");
        if (!saveMapped(d) || !loadPage(d, pageBytes) || !loadPage(d, 0) || !enablePageEdit(d))
            return false;
        d.editor->undo();
        if (!d.editor->toPlainText().startsWith("aa"))
            return false;
        d.editor->redo();
        if (!d.editor->toPlainText().startsWith("Xa"))
            return false;
        if (!loadPage(d, pageBytes))
            return false;
        auto view = d.editor->view();
        auto state = object(workspace_snapshot(model.get(), stack->currentIndex(), &view));
        restoreMapped(state);
        auto &restored = current();
        if (!loadPage(restored, 0) || !enablePageEdit(restored))
            return false;
        restored.editor->undo();
        return restored.editor->toPlainText().startsWith("aa");
    }
    bool mappedEditSmoke() {
        QTemporaryFile f;
        if (!f.open())
            return false;
        QByteArray chunk(1024 * 1024, 'a');
        for (int i = 0; i < 33; ++i)
            if (f.write(chunk) != chunk.size())
                return false;
        f.flush();
        openPath(f.fileName());
        auto &d = current();
        if (!enablePageEdit(d))
            return false;
        d.editor->moveCursor(QTextCursor::Start);
        d.editor->insertPlainText("XYZ");
        if (loadPage(d, pageBytes))
            return false;
        if (!saveMapped(d))
            return false;
        QFile check(d.path);
        if (!check.open(QIODevice::ReadOnly))
            return false;
        return check.size() == 33LL * 1024 * 1024 + 3 && check.read(5) == "XYZaa" &&
               check.seek(check.size() - 3) && check.readAll() == "aaa";
    }
    bool largeSmoke() {
        QTemporaryFile f;
        if (!f.open() || !f.resize(qint64(3) * 1024 * 1024 * 1024))
            return false;
        f.seek(0);
        f.write(QByteArray::fromHex("78e282") + "needle\nneedle");
        f.seek(8 * 1024 * 1024 - 3);
        f.write("boundary fixture");
        f.seek(qint64(2) * 1024 * 1024 * 1024);
        f.write("large fixture");
        f.flush();
        openPath(f.fileName());
        auto &d = current();
        if (!d.largeSize || !d.editor->isReadOnly())
            return false;
        // The malformed two-byte sequence displays as one UTF-16 unit.
        // Searching from the following cursor must not skip the first hit.
        auto cursor = d.editor->textCursor();
        cursor.setPosition(2);
        d.editor->setTextCursor(cursor);
        if (d.editor->origin(2) != 3 || !findLarge("needle", true) || d.offset != 3 ||
            d.editor->textCursor().selectedText() != "needle")
            return false;
        if (!findLarge("needle", true) || d.offset != 10 || !loadPage(d, 0))
            return false;
        if (!findLarge("boundary fixture", true) || d.offset != 8 * 1024 * 1024 - 3)
            return false;
        if (!loadPage(d, qint64(2) * 1024 * 1024 * 1024) ||
            !d.editor->toPlainText().startsWith("large fixture") ||
            d.editor->toPlainText().size() > pageBytes)
            return false;
        return findLarge("boundary fixture", true, true) && current().offset == 8 * 1024 * 1024 - 3;
    }
    bool archiveSmoke() {
        add({}, "scratch contents", "Scratch", true);
        if (!renameScratch(stack->currentIndex(), "Named notes"))
            return false;
        const auto before = archived().size();
        auto *draft = current().editor;
        closeDoc(QMessageBox::Cancel);
        if (current().editor != draft || draft->toPlainText() != "scratch contents" ||
            archived().size() != before)
            return false;
        closeDoc(Keep);
        if (archived().size() != before + 1)
            return false;
        reopenArchived(archived().size() - 1);
        if (current().editor->toPlainText() != "scratch contents" || current().name != "Named notes")
            return false;
        add();
        auto *untitled = current().editor;
        untitled->insertPlainText("unsaved");
        closeDoc(QMessageBox::Cancel);
        if (current().editor != untitled || untitled->toPlainText() != "unsaved")
            return false;
        closeDoc(QMessageBox::Discard);
        if (current().name != "Named notes")
            return false;
        if (archived().size() != before)
            return false;
        QTemporaryFile f;
        if (!f.open())
            return false;
        f.write("disk");
        f.flush();
        openPath(f.fileName());
        current().editor->insertPlainText("draft");
        closeDoc(Keep);
        openPath(f.fileName());
        if (current().editor->toPlainText() != "draftdisk")
            return false;
        f.seek(0);
        return f.readAll() == "disk";
    }
    bool fileSmoke() {
        QTemporaryDir dir;
        if (!dir.isValid())
            return false;
        auto path = dir.filePath("文書.txt");
        QFile file(path);
        if (!file.open(QIODevice::WriteOnly) || file.write("first\r\nlast") != 11)
            return false;
        file.close();
        openPath(path);
        auto *e = current().editor;
        if (e->toPlainText() != "first\nlast")
            return false;
        e->moveCursor(QTextCursor::End);
        e->insertAll(QStringLiteral(" 🦀"));
        if (!save() || e->document()->isModified())
            return false;
        if (!file.open(QIODevice::ReadOnly) ||
            file.readAll() != QStringLiteral("first\r\nlast 🦀").toUtf8())
            return false;
        file.close();
        e->undo();
        if (!e->document()->isModified() || e->toPlainText() != "first\nlast")
            return false;
        e->redo();
        if (e->document()->isModified())
            return false;
        // Exercise the real GUI Save path after redo returns to the saved
        // revision. It must not replace either the file or recovery checkpoint.
        const auto recovery = QDir(qEnvironmentVariable("XDG_STATE_HOME")).filePath("myted/session.json");
        auto statPath = [](const QString &p, struct stat &result) {
            return ::stat(QFile::encodeName(p).constData(), &result) == 0;
        };
        auto sameVersion = [](const struct stat &a, const struct stat &b) {
            return a.st_dev == b.st_dev && a.st_ino == b.st_ino && a.st_size == b.st_size &&
                   a.st_mtim.tv_sec == b.st_mtim.tv_sec && a.st_mtim.tv_nsec == b.st_mtim.tv_nsec;
        };
        struct stat before{}, after{}, recoveryBefore{}, recoveryAfter{};
        if (!statPath(path, before) || !statPath(recovery, recoveryBefore) || !save() ||
            e->document()->isModified() || !statPath(path, after) || !statPath(recovery, recoveryAfter) ||
            !sameVersion(before, after) || !sameVersion(recoveryBefore, recoveryAfter))
            return false;
        e->insertAll(" draft");
        closeDoc(QMessageBox::Cancel);
        if (current().editor != e)
            return false;
        closeDoc(Keep);
        openPath(path);
        if (!current().editor->toPlainText().endsWith(" draft"))
            return false;
        closeDoc(QMessageBox::Discard);
        openPath(path);
        return current().editor->toPlainText() == QStringLiteral("first\nlast 🦀");
    }
    bool activateForInput() {
        show();
        QApplication::processEvents();
        windowHandle()->requestActivate();
        QDeadlineTimer timeout(1000);
        while (!isActiveWindow() && !timeout.hasExpired()) {
            QApplication::processEvents(QEventLoop::AllEvents, 10);
            if (!isActiveWindow())
                QThread::msleep(1);
        }
        return isActiveWindow();
    }
    bool interactionSmoke() {
        if (!activateForInput())
            return false;
        add({}, "abc\nabc\nabc", "Cursor test", false);
        auto *ed = current().editor;
        ed->moveCursor(QTextCursor::Start);
        QKeyEvent down(QEvent::KeyPress, Qt::Key_Down, Qt::ControlModifier | Qt::AltModifier);
        QApplication::sendEvent(ed, &down);
        if (ed->extra.size() != 1)
            return false;
        QKeyEvent key(QEvent::KeyPress, Qt::Key_X, Qt::NoModifier, "x");
        QApplication::sendEvent(ed, &key);
        if (ed->toPlainText() != "xabc\nxabc\nabc")
            return false;
        add({}, "draft", "Test draft", true);
        if (confirmClose(false, QMessageBox::Cancel) != QMessageBox::Cancel)
            return false;
        if (confirmClose(false, QMessageBox::Discard) != QMessageBox::Discard)
            return false;
        add();
        int before = tabs->count();
        auto point = tabs->tabRect(tabs->currentIndex()).center();
        QMouseEvent middle(QEvent::MouseButtonPress, point, tabs->mapToGlobal(point), Qt::MiddleButton,
                           Qt::MiddleButton, Qt::NoModifier);
        QApplication::sendEvent(tabs, &middle);
        if (tabs->count() != before - 1)
            return false;
        QTemporaryFile file;
        if (!file.open())
            return false;
        file.write("drop fixture");
        file.flush();
        QMimeData mime;
        mime.setUrls({QUrl::fromLocalFile(file.fileName())});
        auto *viewport = current().editor->viewport();
        QDragEnterEvent enter(QPoint(5, 5), Qt::CopyAction, &mime, Qt::LeftButton, Qt::NoModifier);
        QApplication::sendEvent(viewport, &enter);
        QDropEvent drop(QPointF(5, 5), Qt::CopyAction, &mime, Qt::LeftButton, Qt::NoModifier);
        QApplication::sendEvent(viewport, &drop);
        return drop.isAccepted() && current().editor->toPlainText() == "drop fixture";
    }
    bool layoutSmoke() {
        if (!activateForInput())
            return false;
        if (menuBar()->isVisible() || !tabs->isVisible())
            return false;
        auto *editor = current().editor;
        QKeyEvent press(QEvent::KeyPress, Qt::Key_Alt, Qt::AltModifier);
        QKeyEvent release(QEvent::KeyRelease, Qt::Key_Alt, Qt::NoModifier);
        QApplication::sendEvent(editor, &press);
        QApplication::sendEvent(editor, &release);
        if (!menuBar()->isVisible() || !tabs->isVisible())
            return false;
        QApplication::sendEvent(editor, &press);
        QApplication::sendEvent(editor, &release);
        if (menuBar()->isVisible() || !tabs->isVisible())
            return false;
        int before = tabs->count();
        QKeyEvent newKey(QEvent::KeyPress, Qt::Key_N, Qt::ControlModifier);
        QApplication::sendEvent(current().editor, &newKey);
        QApplication::processEvents();
        if (tabs->count() != before + 1)
            return false;
        if (findChild<QStatusBar *>())
            return false;
        auto *draft = current().editor;
        draft->insertPlainText("hello world");
        const auto area = draft->viewport()->geometry();
        QKeyEvent info(QEvent::KeyPress, Qt::Key_I, Qt::ControlModifier);
        QApplication::sendEvent(draft, &info);
        QApplication::processEvents();
        auto *popup = findChild<QMenu *>("documentInfo");
        if (!popup || !popup->isVisible() || area != draft->viewport()->geometry())
            return false;
        QStringList values;
        for (auto *label : popup->findChildren<QLabel *>())
            values.append(label->text());
        if (!values.contains("Ln 1, Col 12") || !values.contains("2") || !values.contains("UTF-8"))
            return false;
        if (qEnvironmentVariableIsSet("MYTED_INFO_SCREENSHOT"))
            popup->grab().save(qEnvironmentVariable("MYTED_INFO_SCREENSHOT"));
        popup->close();
        QApplication::processEvents();
        tabs->setCurrentIndex(0);
        if (stack->currentIndex() != 0)
            return false;
        auto *first = current().editor;
        tabs->moveTab(0, tabs->count() - 1);
        if (docs.last().editor != first || stack->widget(stack->count() - 1) != first->scrollHost)
            return false;
        numbersAction->setChecked(false);
        if (current().editor->visibleGutterWidth() != 0)
            return false;
        numbersAction->setChecked(true);
        if (current().editor->visibleGutterWidth() == 0)
            return false;
        titleAction->setChecked(true);
        if (windowFlags() & Qt::FramelessWindowHint)
            return false;
        titleAction->setChecked(false);
        return bool(windowFlags() & Qt::FramelessWindowHint);
    }
};
static int benchmark() {
    Editor e;
    QString text;
    for (int i = 0; i < 100000; ++i)
        text += "A line of plain text with a matching word.\n";
    QElapsedTimer timer;
    timer.start();
    e.setPlainText(text);
    fprintf(stderr, "load ms %lld bytes %lld\n", (long long)timer.elapsed(),
            (long long)text.toUtf8().size());
    timer.restart();
    for (int i = 0; i < 100; ++i) {
        e.moveCursor(QTextCursor::End);
        e.insertPlainText("x");
    }
    fprintf(stderr, "100 single edits ms %lld\n", (long long)timer.elapsed());
    e.setPlainText(text);
    timer.restart();
    auto matches = e.matches(Search("matching"));
    fprintf(stderr, "search ms %lld matches %lld\n", (long long)timer.elapsed(), (long long)matches.size());
    if (matches.size() != 100000)
        return 31;
    timer.restart();
    e.selectMatches(matches.mid(0, 1000));
    matches.clear();
    QKeyEvent key(QEvent::KeyPress, Qt::Key_X, Qt::NoModifier, "x");
    QApplication::sendEvent(&e, &key);
    fprintf(stderr, "1000 edits ms %lld\n", (long long)timer.elapsed());
    if (e.toPlainText().count("matching") != 99000)
        return 32;
    timer.restart();
    e.deleteAll(true, false);
    fprintf(stderr, "1000 deletions ms %lld\n", (long long)timer.elapsed());
    timer.restart();
    int n = e.replaceAll(Search("(matching)"), "$1!", true);
    fprintf(stderr, "99000 regex replacements ms %lld\n", (long long)timer.elapsed());
    return n == 99000 ? 0 : 34;
}
static int linewiseClipboardSmoke() {
    // Linewise clipboard semantics through actual editor/production Rust,
    // without using the system clipboard. Retain plain text for other apps.
    {
        Editor line;
        line.setPlainText("one\ntwo\nthree");
        line.selectMatches({{5,5}});
        auto cut=line.clipboardData(true);
        if(!cut || cut->text()!="two\n" || cut->data(Editor::linewiseMime)!="1" ||
           line.toPlainText()!="one\nthree")return 181;
        line.undo();
        if(line.toPlainText()!="one\ntwo\nthree" || line.textCursor().position()!=5 ||
           line.textCursor().hasSelection())return 182;
        line.selectMatches({{13,13}});
        auto final=line.clipboardData(true);
        if(!final || final->text()!="three\n" || line.toPlainText()!="one\ntwo")return 183;
        line.undo();
        if(line.toPlainText()!="one\ntwo\nthree" || line.textCursor().position()!=13 ||
           line.textCursor().hasSelection())return 184;
        line.setPlainText("abc\ndef");
        line.selectMatches({{1,1}});
        line.pasteMime(cut.get());
        if(line.toPlainText()!="two\nabc\ndef" || line.textCursor().position()!=4)return 185;
        line.undo();
        if(line.toPlainText()!="abc\ndef" || line.textCursor().position()!=1 ||
           line.textCursor().hasSelection())return 186;
        line.selectMatches({{1,1},{5,5}});
        QMimeData pair;pair.setText("α\nβ\n");pair.setData(Editor::linewiseMime,"1");
        line.pasteMime(&pair);
        if(line.toPlainText()!=QStringLiteral("α\nabc\nβ\ndef") || line.extra.size()!=1)return 187;
        line.undo();
        if(line.toPlainText()!="abc\ndef" || line.textCursor().position()!=1 ||
           line.extra.size()!=1 || line.extra.first().pos!=5)return 188;
        line.selectMatches({{1,1},{2,2}});
        line.pasteMime(&pair);
        if(line.toPlainText()!=QStringLiteral("α\nβ\nabc\ndef") || !line.extra.isEmpty())return 189;
        line.setPlainText("abc\ndef");
        line.selectMatches({{2,2},{1,1},{5,5}});
        line.pasteMime(&pair);
        if(line.toPlainText()!=QStringLiteral("α\nabc\nβ\ndef") ||
           line.textCursor().position()!=2 || line.extra.size()!=1)return 195;
        line.undo();
        if(line.toPlainText()!="abc\ndef" || line.textCursor().position()!=2 ||
           line.extra.size()!=2 || line.extra.first().pos!=1 || line.extra.last().pos!=5)return 196;
        line.setPlainText("abc");
        line.selectMatches({{1,1}});
        QMimeData plain;plain.setText("X\n");
        line.pasteMime(&plain);
        if(line.toPlainText()!="aX\nbc")return 190;
        line.setPlainText("abc");
        line.selectMatches({{1,2}});
        auto selected=line.clipboardData(false);
        if(!selected || selected->text()!="b" || selected->hasFormat(Editor::linewiseMime))return 191;
        line.pasteMime(cut.get());
        if(line.toPlainText()!="atwo\nc")return 192;
        line.setPlainText("abc");
        line.selectMatches({{3,3}});
        line.pasteMime(final.get());
        if(line.toPlainText()!="three\nabc" || line.textCursor().position()!=6)return 193;
        line.setPlainText("abc\ndef");
        line.selectMatches({{1,2},{5,5}});
        line.pasteMime(&pair);
        if(line.toPlainText()!=QStringLiteral("aαc\ndβef"))return 194;
        fprintf(stderr,"LINEWISE_CLIPBOARD PASS cut/last/undo/interior/multi/dedupe/generic/selected/mixed\n");
    }
    return 0;
}
static int smoke() {
    {
        Editor colors;colors.resize(320,180);colors.setPlainText(QString("line of text\n").repeated(400));
        colors.show();colors.moveCursor(QTextCursor::Start);QApplication::processEvents();
        if(!colors.highlight->verifyForegroundRepaintGating())return 141;
        fprintf(stderr,"MyTed visible syntax repaint gating PASS\n");
    }
    // Test the real Editor::suggest entry point: stable borrowed history,
    // changed history, undo, and a pending edit not yet reflected in history.
    {
        Editor completion;
        completion.resize(640, 480);
        completion.show();
        completion.setPlainText("alphabet ALPHA alphanumeric al");
        auto suggest = [&] {
            completion.moveCursor(QTextCursor::End);
            completion.suggest();
            completion.completer->popup()->hide();
            return completion.words->stringList();
        };
        const QStringList initial{"ALPHA", "alphabet", "alphanumeric"};
        if (suggest() != initial)
            return 137;
        QTextCursor edit(completion.document());
        edit.insertText("albatross ");
        const QStringList changed{"ALPHA", "albatross", "alphabet", "alphanumeric"};
        if (suggest() != changed)
            return 138;
        completion.undo();
        if (suggest() != initial)
            return 139;
        // Block the editor's textChanged signal (which updates history), not
        // its document's contentsChange signal. Suggest must see the current
        // document during that pending change.
        completion.blockSignals(true);
        edit = QTextCursor(completion.document());
        edit.insertText("albatross ");
        completion.blockSignals(false);
        if (suggest() != changed)
            return 140;
    }
    if(const int result=linewiseClipboardSmoke())return result;
    Editor e;
    e.setPlainText("a\nb\nc\nd");
    e.selectMatches({{2, 2}, {4, 4}});
    e.lineCommand("moveUp");
    if (e.toPlainText() != "b\nc\na\nd" || e.extra.size() != 1)
        return 130;
    e.lineCommand("indent");
    if (e.toPlainText() != "\tb\n\tc\na\nd")
        return 131;
    e.lineCommand("unindent");
    e.lineCommand("deleteLine");
    if (e.toPlainText() != "a\nd")
        return 132;
    e.undo();
    if (e.toPlainText() != "b\nc\na\nd" || e.extra.size() != 1)
        return 133;
    e.setPlainText(QStringLiteral("Expired\n\u2028\u2028DC"));
    if (e.blockCount() != 4 || e.toPlainText() != "Expired\n\n\nDC")
        return 129;
    e.setPlainText("");
    QApplication::clipboard()->setText(QStringLiteral("A\u2028\u2028DC\u2029B\n"));
    e.paste();
    if (e.blockCount() != 5 || e.toPlainText() != "A\n\nDC\nB\n")
        return 127;
    QKeyEvent newline(QEvent::KeyPress, Qt::Key_Return, Qt::ShiftModifier);
    QApplication::sendEvent(&e, &newline);
    if (e.blockCount() != 6)
        return 128;
    e.setPlainText("one\ntwo\nthree");
    e.moveCursor(QTextCursor::Start);
    e.moveCursor(QTextCursor::Down);
    QKeyEvent copyLine(QEvent::KeyPress, Qt::Key_C, Qt::ControlModifier);
    QKeyEvent cutLine(QEvent::KeyPress, Qt::Key_X, Qt::ControlModifier);
    QApplication::sendEvent(&e, &copyLine);
    if (QApplication::clipboard()->text() != "two\n" || e.toPlainText() != "one\ntwo\nthree")
        return 101;
    QApplication::sendEvent(&e, &cutLine);
    if (e.toPlainText() != "one\nthree" || QApplication::clipboard()->text() != "two\n")
        return 102;
    e.undo();
    if (e.toPlainText() != "one\ntwo\nthree")
        return 103;
    e.clearCursors();
    e.moveCursor(QTextCursor::End);
    QApplication::sendEvent(&e, &cutLine);
    if (e.toPlainText() != "one\ntwo" || QApplication::clipboard()->text() != "three\n")
        return 104;
    e.clearCursors();
    e.setPlainText("one\ntwo\nthree");
    e.moveCursor(QTextCursor::Start);
    e.addVertical(true);
    QApplication::sendEvent(&e, &copyLine);
    if (QApplication::clipboard()->text() != "one\ntwo\n")
        return 105;
    QApplication::sendEvent(&e, &cutLine);
    if (e.toPlainText() != "three")
        return 106;
    e.clearCursors();
    e.setPlainText("abc\ndef");
    e.moveCursor(QTextCursor::Start);
    e.addVertical(true);
    QKeyEvent shiftOnly(QEvent::KeyPress, Qt::Key_Shift, Qt::ShiftModifier);
    QApplication::sendEvent(&e, &shiftOnly);
    if (e.extra.size() != 1)
        return 107;
    QKeyEvent selectRight(QEvent::KeyPress, Qt::Key_Right, Qt::ShiftModifier);
    QApplication::sendEvent(&e, &selectRight);
    if (e.textCursor().selectedText() != "a" || e.cursor(e.extra.first()).selectedText() != "d")
        return 108;
    QApplication::clipboard()->setText("X\nY");
    e.pasteAll();
    if (e.toPlainText() != "Xbc\nYef")
        return 109;
    e.selectLine();
    if (!e.textCursor().hasSelection() || !e.extra.first().hasSelection())
        return 110;
    e.clearCursors();
    e.setPlainText("a\nb");
    e.moveCursor(QTextCursor::Start);
    e.addVertical(true);
    e.duplicate();
    if (e.toPlainText() != "a\na\nb\nb")
        return 111;
    e.clearCursors();
    e.setPlainText("root");
    e.moveCursor(QTextCursor::End);
    e.insertPlainText(" A");
    e.undo();
    e.moveCursor(QTextCursor::End);
    e.insertPlainText(" B");
    auto tree = e.historyJson();
    if (tree["nodes"].toArray().size() != 3)
        return 112;
    e.jumpHistory(1);
    if (e.toPlainText() != "root A")
        return 113;
    e.jumpHistory(2);
    if (e.toPlainText() != "root B")
        return 114;
    {
        Editor restored;
        restored.setPlainText("root B");
        restored.loadHistory(tree);
        restored.jumpHistory(1);
        if (restored.toPlainText() != "root A")
            return 115;
    }
    if (tree["nodes"].toArray()[1].toObject()["offset"].toInt(-1) != 4)
        return 116;
    e.jumpHistory(1);
    e.undo();
    e.redo();
    if (e.toPlainText() != "root A")
        return 123;
    auto cached = e.historyJson();
    if (cached["nodes"].toArray()[0].toObject()["preferred"].toInt() != 1)
        return 124;
    if (e.historyJson() != cached)
        return 125;
    {
        Editor random;
        random.setPlainText("");
        QStringList versions{QString()};
        quint32 seed = 42;
        auto next = [&] {
            seed = seed * 1664525u + 1013904223u;
            return seed;
        };
        for (int i = 0; i < 300; ++i) {
            auto old = random.toPlainText();
            auto c = random.textCursor();
            int pos = int(next() % quint32(old.size() + 1));
            if (pos < old.size() && old[pos].isLowSurrogate())
                --pos;
            c.setPosition(pos);
            random.setTextCursor(c);
            if (i % 3 == 0 && pos < old.size()) {
                c.movePosition(QTextCursor::NextCharacter, QTextCursor::KeepAnchor);
                c.removeSelectedText();
            } else
                c.insertText(i % 2 ? QString("x") : QString::fromUtf8(QByteArray::fromHex("f09f9880")));
            versions.append(random.toPlainText());
            if (random.toPlainText() !=
                random.document()->toRawText().replace(QChar::ParagraphSeparator, '\n'))
                return 118;
        }
        for (int i = 0; i < versions.size(); ++i) {
            random.jumpHistory(i);
            if (random.toPlainText() != versions[i])
                return 119;
        }
    }
    e.setPlainText("hello hello");
    auto c = e.textCursor();
    c.setPosition(0);
    e.setTextCursor(c);
    e.addNext();
    QKeyEvent key(QEvent::KeyPress, Qt::Key_X, Qt::NoModifier, "x");
    QApplication::sendEvent(&e, &key);
    if (e.toPlainText() != "x x")
        return 11;
    e.undo();
    if (e.toPlainText() != "hello hello")
        return 12;
    e.clearCursors();
    e.setPlainText("cat12 dog34 cat56");
    auto matches = e.matches(Search("cat[0-9]+"));
    if (matches.size() != 2)
        return 13;
    e.selectMatches(matches);
    QApplication::sendEvent(&e, &key);
    if (e.toPlainText() != "x dog34 x")
        return 14;
    QKeyEvent paste(QEvent::KeyPress, Qt::Key_V, Qt::ControlModifier);
    QApplication::clipboard()->setText("!");
    QApplication::sendEvent(&e, &paste);
    if (e.toPlainText() != "x! dog34 x!")
        return 15;
    e.clearCursors();
    e.setPlainText(QString("cat dog ").repeated(100));
    e.selectMatches(e.matches(Search("cat")));
    e.insertAll("X");
    if (e.toPlainText() != QString("X dog ").repeated(100) || e.extra.size() != 99)
        return 41;
    e.insertAll("!");
    if (e.toPlainText() != QString("X! dog ").repeated(100))
        return 42;
    e.clearCursors();
    e.undo();
    if (e.toPlainText() != QString("X dog ").repeated(100))
        return 43;
    e.undo();
    if (e.toPlainText() != QString("cat dog ").repeated(100))
        return 44;
    e.clearCursors();
    e.setPlainText(QString("cat dog ").repeated(100));
    e.selectMatches(e.matches(Search("cat")));
    e.deleteAll(false, false);
    if (e.toPlainText() != QString(" dog ").repeated(100))
        return 45;
    e.clearCursors();
    e.undo();
    if (e.toPlainText() != QString("cat dog ").repeated(100))
        return 46;
    e.setPlainText("a12 b34");
    if (e.replaceAll(Search("([a-z])([0-9]+)"), "$2-$1", true) != 2 || e.toPlainText() != "12-a 34-b")
        return 47;
    e.undo();
    if (e.toPlainText() != "a12 b34")
        return 48;
    e.setPlainText("a\nb");
    if (e.replaceAll(Search("^"), ">", false) != 2 || e.toPlainText() != ">a\n>b")
        return 49;
    e.clearCursors();
    e.setPlainText("first\nsecond");
    e.moveCursor(QTextCursor::Start);
    e.selectLine();
    if (e.textCursor().selectedText() != QString("first") + QChar::ParagraphSeparator)
        return 51;
    e.clearCursors();
    e.moveCursor(QTextCursor::Start);
    e.duplicate();
    if (e.toPlainText() != "first\nfirst\nsecond")
        return 52;
    e.clearCursors();
    e.setPlainText(QString("cat dog ").repeated(40000));
    e.moveCursor(QTextCursor::End);
    e.insertPlainText("tail");
    if (e.replaceAll(Search("cat"), "X", false) != 40000)
        return 61;
    if (!e.toPlainText().startsWith("X dog "))
        return 62;
    e.undo();
    if (!e.toPlainText().startsWith("cat dog ") || !e.toPlainText().endsWith("tail"))
        return 63;
    e.redo();
    if (!e.toPlainText().startsWith("X dog "))
        return 64;
    e.undo();
    e.undo();
    if (e.toPlainText().endsWith("tail"))
        return 65;
    e.redo();
    e.redo();
    if (!e.toPlainText().startsWith("X dog ") || !e.toPlainText().endsWith("tail"))
        return 66;
    e.undo();
    e.insertPlainText("new");
    QApplication::processEvents();
    e.redo();
    if (e.toPlainText().startsWith("X dog "))
        return 67;
    e.clearCursors();
    e.setPlainText("abcdef");
    QTextCursor a(e.document()), b(e.document());
    a.setPosition(1);
    a.setPosition(4, QTextCursor::KeepAnchor);
    b.setPosition(3);
    b.setPosition(5, QTextCursor::KeepAnchor);
    e.selectMatches({a, b});
    e.insertAll("X");
    if (e.toPlainText() != "aXf")
        return 71;
    e.clearCursors();
    e.setPlainText("a a");
    e.selectMatches(e.matches(Search("a")));
    QInputMethodEvent ime;
    ime.setCommitString(QString::fromUtf8(QByteArray::fromHex("e697a5")));
    QApplication::sendEvent(&e, &ime);
    if (e.toPlainText() != QString::fromUtf8(QByteArray::fromHex("e697a520e697a5")))
        return 72;
    e.clearCursors();
    e.setPlainText("a\nb");
    e.selectMatches(e.matches(Search("^")));
    e.insertAll(">");
    if (e.toPlainText() != ">a\n>b")
        return 73;
    e.clearCursors();
    e.setPlainText("a\nb");
    e.selectAll();
    e.splitLines();
    e.insertAll("X");
    if (e.toPlainText() != "X\nX")
        return 74;
    e.clearCursors();
    auto nbsp = QString::fromUtf8(QByteArray::fromHex("61c2a062"));
    e.setPlainText(nbsp);
    if (e.toPlainText() != nbsp)
        return 81;
    e.clearCursors();
    auto emoji = QString::fromUtf8(QByteArray::fromHex("f09f9880"));
    e.setPlainText((emoji + " cat ").repeated(200));
    e.selectMatches(e.matches(Search("cat")));
    e.insertAll(emoji);
    if (e.toPlainText() != (emoji + " " + emoji + " ").repeated(200))
        return 91;
    e.clearCursors();
    e.setPlainText(QString("cat " + QString(300, 'a') + "\n").repeated(1000));
    auto original = e.toPlainText();
    e.selectMatches(e.matches(Search("cat")));
    e.insertAll("X");
    if (e.toPlainText().count("X") != 1000)
        return 92;
    e.undo();
    if (e.toPlainText() != original)
        return 93;
    e.clearCursors();
    e.setPlainText("a\nb");
    e.moveCursor(QTextCursor::End);
    e.insertPlainText(emoji);
    if (e.toPlainText() != e.document()->toRawText().replace(QChar::ParagraphSeparator, '\n'))
        return 94;
    e.undo();
    if (e.toPlainText() != "a\nb")
        return 95;
    e.redo();
    if (e.toPlainText() != "a\nb" + emoji)
        return 96;
    auto unicode = QString::fromUtf8(
        QByteArray::fromHex("65cc8120e697a5e69cace8aa9e20d8a7d984d8b9d8b1d8a8d98ad8a920f09f98800a"));
    for (QString encoding : {"UTF-8", "UTF-8 BOM", "UTF-16LE", "UTF-16BE", "UTF-32LE", "UTF-32BE"}) {
        for (QString newline : {"LF", "CRLF", "CR"}) {
            auto bytes = encodeText(unicode, encoding, newline);
            QString text, enc, nl;
            if (!decodeText(bytes, text, enc, nl) || enc != encoding || nl != newline)
                return 16;
            text.replace("\r\n", "\n");
            text.replace('\r', '\n');
            if (text != unicode)
                return 17;
            if (encodeText(text, enc, nl) != bytes)
                return 18;
        }
    }
    QString t, enc, nl;
    if (decodeText(QByteArray::fromHex("ff"), t, enc, nl))
        return 19;
    return 0;
}
static bool undoSplicePerf() {
    Editor editor;
    editor.setLineWrapMode(QPlainTextEdit::NoWrap);
    editor.resize(800,500);
    editor.show();
    for (int m : {4,16}) {
        QString text = QStringLiteral("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\n").repeated(m*1024*1024/65);
        editor.setPlainText(text);
        for (int pos : {8, int(text.size()/2), int(text.size()-8)}) {
            QTextCursor cursor(editor.document());
            cursor.setPosition(pos); editor.setTextCursor(cursor);
            const auto original=editor.textCursor().position();
            editor.view(); // Sync the parent revision's cursor before the edit.
            editor.insertPlainText(QStringLiteral("a\U0001F600b\n"));
            const auto changed=editor.document()->toPlainText();
            if(editor.toPlainText()!=changed)return false;
            const auto newpos=editor.textCursor().position();
            QList<qint64> undo,redo;
            for(int i=0;i<8;++i) {
                QElapsedTimer t; t.start(); editor.undo(); undo.append(t.nsecsElapsed()/1000);
                if (editor.document()->toPlainText()!=text || editor.toPlainText()!=text || editor.textCursor().position()!=original) return false;
                t.restart(); editor.redo(); redo.append(t.nsecsElapsed()/1000);
                if (editor.document()->toPlainText()!=changed || editor.toPlainText()!=changed || editor.textCursor().position()!=newpos) return false;
            }
            editor.undo();
            std::sort(undo.begin(),undo.end()); std::sort(redo.begin(),redo.end());
            fprintf(stderr,"undo/redo %dMi UTF16 units offset=%d: median %lld/%lld us max %lld/%lld us\n",m,pos,(long long)undo[4],(long long)redo[4],(long long)undo.last(),(long long)redo.last());
        }
    }
    return true;
}
static bool undoSpliceVisual() {
    Editor editor;
    editor.resize(500,220);
    editor.setCursorWidth(0);
    editor.show();
    const QString initial=QStringLiteral("alpha \U0001F600 beta\nsecond line\nthird line\n");
    editor.setPlainText(initial);
    QTextCursor cursor(editor.document());cursor.setPosition(6);cursor.setPosition(8,QTextCursor::KeepAnchor);
    editor.setTextCursor(cursor);editor.view();
    auto pixels=[&] {
        editor.highlight->waitForHighlight();
        QApplication::processEvents();
        return editor.viewport()->grab().toImage();
    };
    const auto originalPixels=pixels();
    editor.insertPlainText(QStringLiteral("new\U0001F9CA\n"));
    const auto changed=editor.document()->toPlainText();
    const auto changedPosition=editor.textCursor().position();
    const auto changedPixels=pixels();
    if(originalPixels==changedPixels)return false;
    editor.undo();
    if(editor.toPlainText()!=initial||editor.document()->toPlainText()!=initial||
       editor.textCursor().anchor()!=6||editor.textCursor().position()!=8||pixels()!=originalPixels)return false;
    editor.redo();
    if(editor.toPlainText()!=changed||editor.document()->toPlainText()!=changed||
       editor.textCursor().position()!=changedPosition||pixels()!=changedPixels)return false;
    // A pending document edit must use the actual Qt text, not a stale model
    // slice. The older revision remains correct even with signals deferred.
    editor.blockSignals(true);
    QTextCursor pending(editor.document());pending.movePosition(QTextCursor::End);pending.insertText("pending");
    editor.setTextCursor(pending);
    editor.blockSignals(false);
    editor.view();
    const auto retained=editor.historyJson();
    const auto saved=retained["nodes"].toArray().at(retained["current"].toInt()).toObject()["cursors"].toArray().first().toArray();
    if(saved[1].toInt()!=changedPosition)return false;
    editor.undo();
    if(editor.toPlainText()!=initial||editor.document()->toPlainText()!=initial)return false;
    editor.redo();
    return editor.toPlainText()==changed&&editor.document()->toPlainText()==changed;
}
static bool checkpointPerf() {
    constexpr int edits=192;
    for (int m : {4,16}) {
        QString initial;
        initial.resize(m*1024*1024);
        auto *units=initial.data();quint32 seed=19317;
        for(int i=0;i<initial.size();++i) {
            seed^=seed<<13;seed^=seed>>17;seed^=seed<<5;
            units[i]=i%65==64?QChar('\n'):QChar(m==4?'a'+i%23:'!'+seed%90);
        }
        for (int offset : {8,int(initial.size()/2),int(initial.size()-8)}) {
            Editor editor;
            editor.setLineWrapMode(QPlainTextEdit::NoWrap);
            editor.resize(800,500);editor.show();
            editor.highlight->overrideLanguage="Plain Text";
            editor.setPlainText(initial);
            QTextCursor c(editor.document());c.setPosition(offset);editor.setTextCursor(c);
            editor.highlight->waitForHighlight();QApplication::processEvents();
            QList<qint64> times;
            for(int i=0;i<edits;++i) {
                QKeyEvent key(QEvent::KeyPress,Qt::Key_X,Qt::NoModifier,"x");
                QElapsedTimer timer;timer.start();QApplication::sendEvent(&editor,&key);
                times.append(timer.nsecsElapsed()/1000);
                if((i+1)%16==0)QApplication::processEvents();
            }
            auto expected=[&](int n){auto text=initial;text.insert(offset,QString(n,QChar('x')));return text;};
            if(editor.toPlainText()!=expected(edits)||editor.document()->toPlainText()!=expected(edits))return false;
            auto tree=editor.historyJson();auto nodes=tree["nodes"].toArray();
            if(nodes.size()!=edits+1)return false;
            int checkpoints=0;qsizetype encoded=0;
            for(const auto &node:nodes){auto rev=node.toObject();encoded+=rev["text"].toString().size();
                if(rev["offset"].toInt(-1)<0)++checkpoints;}
            QList<qint64> sorted=times;std::sort(sorted.begin(),sorted.end());
            fprintf(stderr,"typing %dMi UTF16 offset=%d p50=%lld p95=%lld p99=%lld max=%lld us; edits64/128/192=%lld/%lld/%lld us; snapshots=%d payload=%lld bytes\n",m,offset,
                (long long)sorted[edits/2],(long long)sorted[edits*95/100],(long long)sorted[edits*99/100],(long long)sorted.last(),
                (long long)times[63],(long long)times[127],(long long)times[191],checkpoints,(long long)encoded);
            tree={};nodes={};
            for(int target:{1,191,63,127}) {
                QElapsedTimer timer;timer.start();editor.jumpHistory(target);auto elapsed=timer.nsecsElapsed()/1000;
                if(editor.toPlainText()!=expected(target)||editor.document()->toPlainText()!=expected(target))return false;
                fprintf(stderr,"branch %dMi offset=%d target=%d %lld us\n",m,offset,target,(long long)elapsed);
            }
        }
    }
    return true;
}
static bool checkpointExtraPerf() {
    for (bool scattered : {true,false}) {
        const int edits=scattered?192:1024;
        QString initial;initial.resize(16*1024*1024);
        auto *units=initial.data();quint32 seed=19317;
        for(int i=0;i<initial.size();++i) {
            seed^=seed<<13;seed^=seed>>17;seed^=seed<<5;
            units[i]=i%65==64?QChar('\n'):QChar(scattered?'!'+seed%90:'a'+i%23);
        }
        Editor editor;editor.setLineWrapMode(QPlainTextEdit::NoWrap);
        editor.resize(800,500);editor.show();editor.highlight->overrideLanguage="Plain Text";
        editor.setPlainText(initial);
        QTextCursor c(editor.document());c.setPosition(8);editor.setTextCursor(c);
        editor.highlight->waitForHighlight();QApplication::processEvents();
        QList<qint64> times;
        for(int i=0;i<edits;++i) {
            if(scattered){c=editor.textCursor();c.setPosition(i%2?16:8);editor.setTextCursor(c);}
            QKeyEvent key(QEvent::KeyPress,Qt::Key_X,Qt::NoModifier,"x");
            QElapsedTimer timer;timer.start();QApplication::sendEvent(&editor,&key);
            times.append(timer.nsecsElapsed()/1000);
            if((i+1)%16==0)QApplication::processEvents();
        }
        auto expected=[&](int n){
            auto text=initial;
            if(scattered) {
                for(int i=0;i<n;++i)text.insert(i%2?16:8,QChar('x'));
            } else {
                text.insert(8,QString(n,QChar('x')));
            }
            return text;
        };
        if(editor.toPlainText()!=expected(edits)||editor.document()->toPlainText()!=expected(edits))return false;
        auto tree=editor.historyJson();auto nodes=tree["nodes"].toArray();
        if(nodes.size()!=edits+1)return false;
        int checkpoints=0;qsizetype encoded=0;
        for(const auto &node:nodes){auto rev=node.toObject();encoded+=rev["text"].toString().size();
            if(rev["offset"].toInt(-1)<0)++checkpoints;}
        QList<qint64> sorted=times;std::sort(sorted.begin(),sorted.end());
        fprintf(stderr,"%s %d edits p50=%lld p95=%lld p99=%lld max=%lld us; edits64/128/last=%lld/%lld/%lld us; snapshots=%d payload=%lld bytes\n",
            scattered?"scattered":"long contiguous",edits,(long long)sorted[edits/2],(long long)sorted[edits*95/100],(long long)sorted[edits*99/100],(long long)sorted.last(),
            (long long)times[63],(long long)times[127],(long long)times.last(),checkpoints,(long long)encoded);
        tree={};nodes={};
        for(int target:{1,edits-1,edits/2-1,edits}) {
            QElapsedTimer timer;timer.start();editor.jumpHistory(target);auto elapsed=timer.nsecsElapsed()/1000;
            if(editor.toPlainText()!=expected(target)||editor.document()->toPlainText()!=expected(target))return false;
            fprintf(stderr,"%s branch target=%d %lld us\n",scattered?"scattered":"long contiguous",target,(long long)elapsed);
        }
    }
    return true;
}
static std::optional<int> runWindowChecks(QApplication &app) {
    if(qEnvironmentVariableIsSet("MYTED_LAUNCHER_ASSET_SMOKE")){
        QFile embedded(":/myted.svg"),installed(qEnvironmentVariable("MYTED_LAUNCHER_ASSET_SMOKE"));
        if(!embedded.open(QIODevice::ReadOnly)||!installed.open(QIODevice::ReadOnly))return 163;
        const auto svg=embedded.readAll();
        if(svg.isEmpty()||svg!=installed.readAll())return 163;
        if(app.windowIcon().isNull())return 163;
        const QIcon packaged(installed.fileName()),fallback(":/myted.svg");
        auto rendersLike=[&](const QIcon &icon,const QIcon &expected){
            if(icon.isNull()||expected.isNull())return false;
            for(int size:{16,32,64}){
                const auto actual=icon.pixmap(size,size).toImage();
                const auto wanted=expected.pixmap(size,size).toImage();
                if(actual.isNull()||wanted.isNull()||actual!=wanted||
                   actual.pixelColor(actual.width()/2,actual.height()/2).alpha()==0)return false;
            }
            return true;
        };
        if(!rendersLike(fallback,packaged))return 163;

        // Exercise the same startup resolver in an isolated icon search root,
        // never depend on an older globally installed icon or user's override.
        QTemporaryDir theme;
        if(!theme.isValid())return 163;
        QIcon::setThemeSearchPaths({theme.path()});
        QIcon::setFallbackSearchPaths({});
        QIcon::setFallbackThemeName(QString());
        QIcon::setThemeName("myted-test-empty");
        if(QIcon::hasThemeIcon("myted"))return 163;
        app.setWindowIcon(launcherIcon());
        if(!rendersLike(app.windowIcon(),fallback))return 163;
        QDir root(theme.path());
        if(!root.mkpath("hicolor/scalable/apps"))return 163;
        QFile index(root.filePath("hicolor/index.theme"));
        const QByteArray metadata("[Icon Theme]\nName=Hicolor\nDirectories=scalable/apps\n"
                                  "[scalable/apps]\nSize=64\nType=Scalable\nMinSize=16\nMaxSize=64\n"
                                  "Context=Applications\n");
        if(!index.open(QIODevice::WriteOnly)||index.write(metadata)!=metadata.size())return 163;
        index.close();
        if(!QFile::copy(installed.fileName(),root.filePath("hicolor/scalable/apps/myted.svg")))return 163;
        QIcon::setThemeName("hicolor");
        if(!QIcon::hasThemeIcon("myted"))return 163;
        app.setWindowIcon(launcherIcon());
        if(app.windowIcon().name()!="myted"||!rendersLike(app.windowIcon(),packaged))return 163;
        fprintf(stderr,"LAUNCHER_ASSET PASS packaged SVG equals embedded fallback, both theme and fallback rendered at 16/32/64 pix\n");
        return 0;
    }
    if(qEnvironmentVariableIsSet("MYTED_EDITING_SMOKE")){
        QtChecks checks;
        if(!checks.pairedDelimiterSmoke())return 165;
        if(const int result=linewiseClipboardSmoke())return result;
        if(!checks.smartReturnSmoke())return 166;
        if(!checks.repeatedSelectionSmoke())return 167;
        fprintf(stderr,"EDITING_GROUP PASS paired delimiters, linewise clipboard, smart Return, repeated selection\n");
        return 0;
    }
    if(qEnvironmentVariableIsSet("MYTED_PHYSICAL_DELETE_SMOKE"))return QtChecks().physicalDeleteSmoke()?0:168;
    if(qEnvironmentVariableIsSet("MYTED_NATIVE_DELETE_SMOKE"))return QtChecks().nativeDeleteSmoke()?0:168;
    if(qEnvironmentVariableIsSet("MYTED_PAIRED_DELIMITER_SMOKE"))return QtChecks().pairedDelimiterSmoke()?0:165;
    if(qEnvironmentVariableIsSet("MYTED_MENU_NAVIGATION_SMOKE"))return QtChecks().menuNavigationSmoke()?0:156;
    if(qEnvironmentVariableIsSet("MYTED_LAYOUT_EDGE_SMOKE"))return QtChecks().layoutEdgeSmoke()?0:154;
    if(qEnvironmentVariableIsSet("MYTED_SLIM_STYLE_SMOKE"))return QtChecks().slimStyleSmoke()?0:155;
    if(qEnvironmentVariableIsSet("MYTED_TAB_LIFETIME_SMOKE"))return QtChecks().tabLifetimeSmoke()?0:147;
    if (qEnvironmentVariableIsSet("MYTED_RECOVERY_WRITE_PERF"))
        return QtChecks().recoveryWritePerf() ? 0 : 149;
    if (qEnvironmentVariableIsSet("MYTED_CHECKPOINT_EXTRA"))
        return checkpointExtraPerf() ? 0 : 148;
    if (qEnvironmentVariableIsSet("MYTED_CHECKPOINT_PERF"))
        return checkpointPerf() ? 0 : 147;
    if (qEnvironmentVariableIsSet("MYTED_UNDO_SPLICE_VISUAL"))
        return undoSpliceVisual() ? 0 : 146;
    if (qEnvironmentVariableIsSet("MYTED_UNDO_SPLICE_PERF"))
        return undoSplicePerf() ? 0 : 145;
    if(qEnvironmentVariableIsSet("MYTED_PAGED_SHIFT_WHEEL_SMOKE"))return QtChecks().pagedShiftWheelSmoke()?0:164;
    if (qEnvironmentVariableIsSet("MYTED_SCROLL_END_SMOKE"))
        return QtChecks().scrollEndSmoke() ? 0 : 136;
    if (qEnvironmentVariableIsSet("MYTED_SCROLL_SMOKE"))
        return QtChecks().scrollSmoke() ? 0 : 135;
    if (qEnvironmentVariableIsSet("MYTED_PAGE_HISTORY_SMOKE"))
        return QtChecks().pageHistorySmoke() ? 0 : 126;
    if (qEnvironmentVariableIsSet("MYTED_MANY_LINES_SMOKE"))
        return QtChecks().manyLinesSmoke() ? 0 : 122;
    if(qEnvironmentVariableIsSet("MYTED_LONG_LINE_HIGHLIGHT_SMOKE"))return QtChecks().longLineHighlightSmoke()?0:158;
    if (qEnvironmentVariableIsSet("MYTED_VIEWPORT_SYNTAX_SMOKE"))
        return QtChecks().viewportSyntaxSmoke() ? 0 : 121;
    if (qEnvironmentVariableIsSet("MYTED_SYNTAX_SMOKE"))
        return QtChecks().syntaxSmoke() ? 0 : 120;
    if(qEnvironmentVariableIsSet("MYTED_LITERAL_PERF"))return QtChecks().literalSearchPerfSmoke()?0:144;
    if(qEnvironmentVariableIsSet("MYTED_METADATA_SMOKE"))return QtChecks().metadataCheckpointSmoke()?0:143;
    if(qEnvironmentVariableIsSet("MYTED_SEARCH_COUNT_COALESCING"))return QtChecks().searchCountCoalescingSmoke()?0:153;
    if(qEnvironmentVariableIsSet("MYTED_THEME_REGIONS_SMOKE"))return QtChecks().themeRegionsSmoke()?0:152;
    if(qEnvironmentVariableIsSet("MYTED_THEME_VISIBILITY_SMOKE"))return QtChecks().themeVisibilitySmoke()?0:152;
    if(qEnvironmentVariableIsSet("MYTED_PIXEL_SCROLL_SMOKE"))return QtChecks().pixelScrollSmoke()?0:151;
    if(qEnvironmentVariableIsSet("MYTED_MULTICURSOR_PROJECTION_SMOKE"))return QtChecks().multicursorProjectionSmoke()?0:162;
    if(qEnvironmentVariableIsSet("MYTED_GRAPH_TOPOLOGY_PERF"))return QtChecks().graphTopologyPerf()?0:150;
    if(qEnvironmentVariableIsSet("MYTED_ROOT_SEED_SMOKE"))return QtChecks().rootSeedSmoke()?0:156;
    if(qEnvironmentVariableIsSet("MYTED_HISTORY_PERF_SMOKE"))return QtChecks().historyPerfSmoke()?0:142;
    if (qEnvironmentVariableIsSet("MYTED_HISTORY_SMOKE"))
        return QtChecks().historyGraphSmoke() ? 0 : 117;
    if (qEnvironmentVariableIsSet("MYTED_SEARCH_SMOKE"))
        return QtChecks().searchPanelSmoke() ? 0 : 99;
    if (qEnvironmentVariableIsSet("MYTED_SPARSE_EDIT_SMOKE"))
        return QtChecks().sparseEditSmoke() ? 0 : 98;
    if (qEnvironmentVariableIsSet("MYTED_MAPPED_EDIT_SMOKE"))
        return QtChecks().mappedEditSmoke() ? 0 : 97;
    if (qEnvironmentVariableIsSet("MYTED_LARGE_SMOKE"))
        return QtChecks().largeSmoke() ? 0 : 85;
    if(qEnvironmentVariableIsSet("MYTED_NATIVE_FILE_DROP_SMOKE"))return QtChecks().nativeFileDropSmoke()?0:166;
    if(qEnvironmentVariableIsSet("MYTED_FILE_DROP_COPY_SMOKE"))return QtChecks().fileDropCopySmoke()?0:165;
    if (qEnvironmentVariableIsSet("MYTED_FILE_SMOKE"))
        return QtChecks().fileSmoke() ? 0 : 134;
    if (qEnvironmentVariableIsSet("MYTED_ARCHIVE_SMOKE"))
        return QtChecks().archiveSmoke() ? 0 : 84;
    if (qEnvironmentVariableIsSet("MYTED_INTERACTION_SMOKE"))
        return QtChecks().interactionSmoke() ? 0 : 83;
    if (qEnvironmentVariableIsSet("MYTED_REFRESH_CHECK"))
        return QtChecks().refreshFixture() ? 0 : 82;
    if(qEnvironmentVariableIsSet("MYTED_SECONDARY_DIALOG_SMOKE"))return QtChecks().secondaryDialogSmoke()?0:157;
    if (qEnvironmentVariableIsSet("MYTED_DIALOG_SCREENSHOT"))
        return QtChecks().dialogSmoke() ? 0 : 55;
    if (qEnvironmentVariableIsSet("MYTED_RECOVERY_CHECK"))
        return QtChecks().recoveryFixture() ? 0 : 33;
    if (qEnvironmentVariableIsSet("MYTED_CRASH_FIXTURE")) {
        QtChecks w;
        w.crashFixture();
        return app.exec();
    }
    if (qEnvironmentVariableIsSet("MYTED_LAYOUT_SMOKE"))
        return QtChecks().layoutSmoke() ? 0 : 21;
    return std::nullopt;
}
