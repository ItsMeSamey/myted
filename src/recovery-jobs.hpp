    struct RecoveryState {
        std::unique_ptr<void,decltype(&recovery_free)> handle{recovery_new(),recovery_free};
        QJsonObject root;
        QPointer<Editor> placeholder,active;
        int revision=0,index=0,delay=0;
        QString name;
        QProgressDialog *progress=nullptr;
    };
    bool admitting=false,interacted=false;

    struct RestoredFile:OpenFile {
        QJsonObject saved;
        bool mapped=false,same=false,detached=false;
        void restore(void *handle){
            saved=object(recovery_next(handle));
            path=saved["path"].toString();
            const bool dirty=saved["dirty"].toBool();
            if(saved["large"].toBool()){
                const auto name=path.toUtf8();
                const auto json=QJsonDocument(saved).toJson(QJsonDocument::Compact);
                meta=object(pager_reopen_exact(pager.get(),name.constData(),json.constData()));
                same=!meta.isEmpty()&&!meta.contains("error");
                if(!same&&!dirty)
                    meta=object(pager_run(pager.get(),name.constData(),saved["offset"].toString().toLongLong(),history.get()));
                mapped=!meta.isEmpty()&&!meta.contains("error")&&(!dirty||!meta["newline"].toString().isEmpty());
                if(!mapped&&!dirty)return;
                detached=!mapped;
            }
            const auto text=(mapped&&!dirty?meta:saved)["text"].toString();
            const auto cache=saved.take("history").toObject();
            if(!prepare(text,(!mapped||same)?cache:QJsonObject{}))document.reset();
        }
    };
    void installRestored(RestoredFile &file){
        auto &o=file.saved;
        if(!file.document)return;
        const bool dirty=o["dirty"].toBool();
        auto editor=std::make_unique<Editor>();
        editor->installRoot(file.document.release(),file.history.release(),
                            file.mapped?file.pager.release():nullptr,file.path);
        if(file.mapped){
            installLarge(file.path,o["offset"].toString().toLongLong(),file.meta,std::move(editor),true);
            if(dirty){enablePageEdit(current());current().editor->document()->setModified(true);}
        }else if(file.detached){
            add({},{},o["name"].toString()+" (recovered page)",true,0,"UTF-8","LF",{},std::move(editor),{},true);
        }else{
            add(file.path,{},o["name"].toString(),dirty,o["cursor"].toInt(),
                o["encoding"].toString("UTF-8"),o["newline"].toString("LF"),
                QByteArray::fromHex(o["baseline"].toString().toLatin1()),std::move(editor),o["saved_len"],true);
        }
        auto *e=current().editor;
        if(!file.recoveredRanges.isUndefined())e->applyRecoveredRanges(file.recoveredRanges);
        e->highlight->overrideLanguage=o["syntax"].toString();
        e->highlight->refresh();
    }
    void recoverNext(std::shared_ptr<RecoveryState> state){
        if(state->index>=state->root["count"].toInt()){
            state->progress->hide();state->progress->deleteLater();
            if(!interacted&&state->active)stack->setCurrentIndex(tabFor(state->active));
            restoring=false;
            current().editor->setFocus();updateUi();
            if(interacted)schedule();
            if(state->root["blocked"].toBool())notify("Unable to read session. Recovery writes disabled.");
            if(state->root.contains("recoveryBackup"))
                notify("Recovered last checkpoint. Backup in "+state->root["recoveryBackup"].toString(),15000);
            if(!opening)nextFile();
            return;
        }
        auto file=std::make_shared<RestoredFile>();
        auto *watcher=new QFutureWatcher<void>(this);
        connect(watcher,&QFutureWatcher<void>::finished,this,[=]{
            watcher->deleteLater();
            admitting=true;
            auto *previous=stack->currentWidget();
            if(file->document){
                installRestored(*file);
                auto *added=current().editor;
                if(state->index==state->root["active"].toInt()||!state->active)state->active=added;
                auto *scratch=state->placeholder.data();
                const int index=tabFor(scratch);
                if(scratch&&index>=0&&scratch->document()->revision()==state->revision&&
                   !scratch->document()->isModified()&&docs[index].name==state->name&&docs[index].path.isEmpty()){
                    if(previous==scratch->scrollHost)previous=nullptr;
                    workspace_remove_placeholder(model.get(),index);
                    scratch->retire();docs.removeAt(index);
                    stack->removeWidget(scratch->scrollHost);
                    QSignalBlocker block(tabs);tabs->removeTab(index);
                    scratch->scrollHost->deleteLater();
                    state->placeholder=nullptr;
                }
                if(interacted&&previous)stack->setCurrentWidget(previous);
                else if(state->active)stack->setCurrentIndex(tabFor(state->active));
                current().editor->setFocus();updateUi();
            }
            admitting=false;
            state->progress->setValue(++state->index);
            recoverNext(state);
        });
        watcher->setFuture(QtConcurrent::run(filePool(),[state,file]{
            if(state->delay)QThread::msleep(state->delay);
            file->restore(state->handle.get());
        }));
    }
    void startRecovery(int delay){
        auto state=std::make_shared<RecoveryState>();
        state->delay=delay;
        admitting=true;
        prefs=workspace_preferences(model.get(),nullptr,false);
        add();theme();menuBar()->hide();
        state->placeholder=current().editor;
        state->revision=current().editor->document()->revision();
        state->name=current().name;
        admitting=false;
        state->progress=new QProgressDialog(tr("Restoring session…"),{},0,0,this);
        state->progress->setCancelButton(nullptr);
        state->progress->setAttribute(Qt::WA_ShowWithoutActivating);
        state->progress->setWindowModality(Qt::NonModal);
        state->progress->setAutoClose(false);
        state->progress->setMinimumDuration(120);
        state->progress->setValue(0);
        auto *watcher=new QFutureWatcher<void>(this);
        connect(watcher,&QFutureWatcher<void>::finished,this,[=]{
            watcher->deleteLater();
            admitting=true;
            workspace_adopt_session(model.get(),state->handle.get());
            const auto was=prefs;
            prefs=workspace_preferences(model.get(),nullptr,false);
            {
                QSignalBlocker a(titleAction),b(numbersAction);
                titleAction->setChecked(prefs.systemTitle);
                numbersAction->setChecked(prefs.lineNumbers);
            }
            if(was.systemTitle!=prefs.systemTitle){
                auto flags=windowState();setWindowFlag(Qt::FramelessWindowHint,!prefs.systemTitle);
                controls->setVisible(!prefs.systemTitle);show();setWindowState(flags);
            }
            for(auto &d:docs){
                auto font=d.editor->font();font.setPointSize(prefs.fontSize);d.editor->setFont(font);
                d.editor->showNumbers(prefs.lineNumbers);
                d.editor->setLineWrapMode(prefs.wrap?QPlainTextEdit::WidgetWidth:QPlainTextEdit::NoWrap);
            }
            theme();admitting=false;
            state->progress->setMaximum(state->root["count"].toInt());
            recoverNext(state);
        });
        watcher->setFuture(QtConcurrent::run(filePool(),[state]{
            if(state->delay)QThread::msleep(state->delay);
            state->root=object(recovery_start(state->handle.get()));
        }));
    }
