// Private members of MyTed's Window. Workers never touch the live workspace.
#ifdef MYTED_QA_FIXTURES
    int fileTestDelay=0;
#else
    static constexpr int fileTestDelay=0;
#endif
    static QThreadPool *filePool(){
        static QThreadPool pool;
        pool.setMaxThreadCount(2);
        return &pool;
    }
    struct PreparedRoot {
        std::unique_ptr<QTextDocument> document;
        std::unique_ptr<void,decltype(&history_free)> history{history_new(),history_free};
        QJsonValue recoveredRanges{QJsonValue::Undefined};
        bool prepare(QString text,const QJsonObject &cache={}){
            // QTextDocument is reentrant. All layout and editing occur on
            // one thread at a time, with no widget attached during creation.
            document=std::make_unique<QTextDocument>();
            document->setDocumentLayout(new QPlainTextDocumentLayout(document.get()));
            document->setUndoRedoEnabled(false);
            document->setPlainText(text.replace(QChar::LineSeparator,'\n'));
            document->setModified(false);
            auto raw=document->toRawText();
            raw.replace(QChar::ParagraphSeparator,'\n');
            // Validate against Qt's actual normalized text before adopting a
            // checkpoint. A stale graph falls back to a fresh undo root.
            if(!cache.isEmpty()&&history_restore_root(history.get(),
                    QJsonDocument(cache).toJson(QJsonDocument::Compact).constData(),raw.utf16(),raw.size())){
                const auto active=cache["nodes"].toArray().at(cache["current"].toInt()).toObject();
                recoveredRanges=active["cursors"];
                document->moveToThread(nullptr);
                return true;
            }
            const int cursor[]={0,0};
            const auto time=QDateTime::currentDateTime().toString(Qt::ISODateWithMs).toUtf8();
            const bool ready=history_record(history.get(),raw.utf16(),raw.size(),-1,0,raw.size(),time.constData(),cursor,1);
            document->moveToThread(nullptr);
            return ready;
        }
        void preparePage(void *job){
            size_t len=0;
            const auto *bytes=mapped_job_text(job,&len);
            if(!bytes)return;
            // Attaching a fresh plain-text layout reshapes giant rows on the
            // GUI thread. Keep the editor's lazy layout for those frames.
            const QByteArrayView raw(bytes,qsizetype(len));
            for(qsizetype at=0;at<raw.size();){
                const auto next=raw.indexOf('\n',at);
                if((next<0?raw.size():next)-at>8192)return;
                if(next<0)break;
                at=next+1;
            }
            if(prepare(QString::fromUtf8(bytes,qsizetype(len))))
                mapped_job_prepared(job);
            else document.reset();
        }
        bool install(Editor *owner){
            if(!document)return false;
            owner->installRoot(document.release(),history.release(),nullptr,{});
            return true;
        }
    };
    struct OpenFile : PreparedRoot {
        QString path,preview;
        QJsonObject meta;
        QByteArray stamp;
        std::unique_ptr<void,decltype(&pager_free)> pager{pager_new(),pager_free};
        std::atomic_bool canceled{false},previewReady{false};

        void read(int delay){
            if(delay)QThread::msleep(delay);
            if(canceled)return;
            const auto name=path.toUtf8();
            stamp=take(file_stamp(name.constData()));
            meta=object(file_read(name.constData()));
            if(canceled||meta.contains("error"))return;
            if(meta["large"].toBool()){
                meta=object(pager_run(pager.get(),name.constData(),0,history.get()));
                if(meta.contains("error"))return;
                meta["large"]=true;
            }
            auto text=meta.take("text").toString();
            if(text.size()>65536){
                preview=text.left(512).section('\n',0,3).left(240);
                previewReady=true;
                if(delay)QThread::msleep(delay);
            }
            if(canceled)return;
            if(!prepare(std::move(text)))meta["error"]="Unable to initialize undo history";
            if(stamp.isEmpty()||stamp!=take(file_stamp(name.constData())))
                meta["error"]="File changed while opening";
        }
    };
    QStringList openQueue;
    bool opening=false,keepOpenFocus=false;
    void queueFiles(const QStringList &paths){
        for(const auto &path:paths)if(!path.isEmpty())openQueue.append(path);
        if(!opening&&!restoring)nextFile();
    }
    void nextFile(){
        if(openQueue.isEmpty()){opening=false;keepOpenFocus=false;return;}
        opening=true;
        const auto requested=openQueue.takeFirst();
        const QPointer<Editor> anchor=current().editor;
        const auto revision=anchor->document()->revision();
        const auto ownership=anchor->mappedOwnershipEpoch();
        auto job=std::make_shared<OpenFile>();
        auto *progress=new QProgressDialog(tr("Opening file…"),tr("Cancel"),0,0,this);
        progress->setAttribute(Qt::WA_ShowWithoutActivating);
        progress->setWindowModality(Qt::NonModal);
        progress->setAutoClose(false);
        connect(progress,&QProgressDialog::canceled,this,[job]{job->canceled=true;});
        auto *ticker=new QTimer(progress);
        connect(ticker,&QTimer::timeout,progress,[job,progress,ticker]{
            if(!job->previewReady||job->canceled)return;
            ticker->stop();
            auto *label=new QLabel(job->preview,progress);
            label->setTextFormat(Qt::PlainText);
            label->setWordWrap(true);
            label->setMaximumWidth(460);
            progress->setLabel(label);
        });
        ticker->start(24);
        progress->show();
        auto finish=[=]{
            progress->hide();progress->deleteLater();
            QTimer::singleShot(0,this,[this]{nextFile();});
            if(!anchor||current().editor!=anchor||anchor->document()->revision()!=revision||
               anchor->mappedOwnershipEpoch()!=ownership)keepOpenFocus=true;
            if(job->canceled)return;
            if(job->path.isEmpty()){notify(job->meta["error"].toString(),10000);return;}
            if(destinations.contains(job->path)){notify("Destination save in progress");return;}
            auto existing=object(file_lookup(model.get(),job->path.toUtf8().constData()));
            const bool focus=!keepOpenFocus;
            if(existing.contains("focus")){
                if(focus){stack->setCurrentIndex(existing["focus"].toInt());updateUi();schedule(true);}
                return;
            }
            if(existing.contains("archive")){if(focus)reopenArchived(existing["archive"].toInt());return;}
            if(job->meta.contains("error")){notify(job->meta["error"].toString(),10000);return;}
            if(!job->document)return;
            auto *previous=stack->currentWidget();
            auto editor=std::make_unique<Editor>();
            auto &meta=job->meta;
            const bool paged=meta["large"].toBool();
            editor->installRoot(job->document.release(),job->history.release(),
                                paged?job->pager.release():nullptr,job->path);
            if(paged)installLarge(job->path,0,meta,std::move(editor),true);
            else{
                add(job->path,{},QFileInfo(job->path).fileName(),false,0,
                    meta["encoding"].toString(),meta["newline"].toString(),
                    QByteArray::fromHex(meta["baseline"].toString().toLatin1()),std::move(editor),{},true);
                current().editor->highlight->refresh();
            }
            if(!focus&&previous){stack->setCurrentWidget(previous);current().editor->setFocus();updateUi();}
        };
        auto *resolve=new QFutureWatcher<void>(this);
        connect(resolve,&QFutureWatcher<void>::finished,this,[=]{
            resolve->deleteLater();
            if(job->canceled||job->path.isEmpty()||
               !object(file_lookup(model.get(),job->path.toUtf8().constData())).isEmpty()){
                finish();return;
            }
            auto *reader=new QFutureWatcher<void>(this);
            connect(reader,&QFutureWatcher<void>::finished,this,[reader,finish]{reader->deleteLater();finish();});
            reader->setFuture(QtConcurrent::run(filePool(),[job,delay=fileTestDelay]{job->read(delay);}));
        });
        resolve->setFuture(QtConcurrent::run(filePool(),[job,requested]{
            job->meta=object(file_resolve(requested.toUtf8().constData()));
            job->path=job->meta["path"].toString();
        }));
    }

    using Completion=std::function<void(bool)>;
    struct BatchItem {
        QPointer<Editor> owner;
        int revision;
        QString path;
    };
    QList<BatchItem> batch;
    QPointer<QProgressDialog> batchProgress;
    QSet<Editor*> choosing;
    QSet<QString> destinations;
    QHash<Editor*,bool> namedWrites;

    int tabFor(Editor *editor) const {
        for(int i=0;i<docs.size();++i)if(docs[i].editor==editor)return i;
        return -1;
    }
    void advanceBatch(bool ok){
        if(!batchProgress)return;
        if(!ok||batchProgress->wasCanceled()||batch.isEmpty()){
            batch.clear();
            batchProgress->hide();batchProgress->deleteLater();batchProgress=nullptr;
            return;
        }
        batchProgress->setValue(batchProgress->maximum()-batch.size());
        const auto item=batch.takeFirst();
        const auto index=tabFor(item.owner);
        if(index<0||item.owner->document()->revision()!=item.revision||docs[index].path!=item.path){
            notify("Save all stopped because a pending buffer changed");
            advanceBatch(false);return;
        }
        auto &doc=docs[index];
        batchProgress->setLabelText(tr("Saving %1…").arg(doc.name));
        auto next=[this](bool success){
            QTimer::singleShot(0,this,[this,success]{advanceBatch(success);});
        };
        if(!item.owner->document()->isModified()){next(true);return;}
        if(doc.largeSize)startPage(doc,SavePage,false,next);
        else if(doc.path.isEmpty())chooseDestination(item.owner,false,next);
        else saveNamed(item.owner,false,false,false,{}, {},next);
    }
    void saveAll(){
        if(batchProgress||!namedWrites.isEmpty()||!choosing.isEmpty()||restoring)return;
        for(auto &doc:docs)if(savingPage(doc.editor))return;
        for(auto &doc:docs)if(doc.editor->document()->isModified())
            batch.append({doc.editor,doc.editor->document()->revision(),doc.path});
        if(batch.isEmpty())return;
        batchProgress=new QProgressDialog(tr("Saving files…"),tr("Stop after this file"),0,batch.size(),this);
        batchProgress->setAutoReset(false);
        batchProgress->setWindowModality(Qt::NonModal);
        batchProgress->setAttribute(Qt::WA_ShowWithoutActivating);
        batchProgress->show();
        advanceBatch(true);
    }
    void chooseDestination(Editor *editor,bool closeAfter=false,Completion done={}){
        const int index=tabFor(editor);
        if(index<0||restoring||choosing.contains(editor)||namedWrites.contains(editor)||docs[index].largeSize){
            notify(restoring?tr("Finishing session recovery"):tr("Save As unavailable for this buffer"));
            if(done)done(false);
            return;
        }
        choosing.insert(editor);
        const QPointer<Editor> owner(editor);
        auto *picker=new QFileDialog(this,tr("Save %1 as").arg(docs[index].name),docs[index].path);
        picker->setAcceptMode(QFileDialog::AcceptSave);
        picker->setFileMode(QFileDialog::AnyFile);
        picker->setAttribute(Qt::WA_DeleteOnClose);
        connect(picker,&QFileDialog::finished,this,[=](int accepted){
            const QString selected=picker->selectedFiles().value(0);
            if(!accepted||selected.isEmpty()||!owner||owner->retired()){
                choosing.remove(editor);if(done)done(false);return;
            }
            resolveDestination(owner,selected,closeAfter,done);
        });
        picker->open();
    }
    void resolveDestination(Editor *editor,QString selected,bool closeAfter,Completion done){
        struct Destination { QJsonObject resolved; QByteArray stamp; };
        const QPointer<Editor> owner(editor);
        const int revision=editor->document()->revision();
        auto target=std::make_shared<Destination>();
        auto *watcher=new QFutureWatcher<void>(this);
        connect(watcher,&QFutureWatcher<void>::finished,this,[=]{
            watcher->deleteLater();
            choosing.remove(editor);
            const auto path=target->resolved["path"].toString();
            const auto index=tabFor(owner);
            const auto existing=object(file_lookup(model.get(),path.toUtf8().constData()));
            if(index<0||!owner||owner->retired()||owner->document()->revision()!=revision||
               path.isEmpty()||destinations.contains(path)||existing.contains("archive")||
               existing["focus"].toInt(index)!=index){
                notify(target->resolved["error"].toString("The destination is in use or the buffer changed. Choose Save As again."),10000);
                if(done)done(false);
                return;
            }
            saveNamed(owner,false,false,closeAfter,path,target->stamp,done);
        });
        watcher->setFuture(QtConcurrent::run(filePool(),[target,selected]{
            target->resolved=object(file_resolve(selected.toUtf8().constData()));
            const auto path=target->resolved["path"].toString();
            if(!path.isEmpty())target->stamp=take(file_stamp(path.toUtf8().constData()));
        }));
    }
    void saveNamed(Editor *editor,bool normalize=false,bool overwrite=false,bool closeAfter=false,
                   QString target={},QByteArray stamp={},Completion done={}){
        if(namedWrites.contains(editor)||choosing.contains(editor)){
            if(namedWrites.contains(editor))namedWrites[editor]=true;
            if(done)done(false);
            return;
        }
        const int index=tabFor(editor);
        if(index<0){if(done)done(false);return;}
        const auto view=editor->view();
        const auto revision=editor->document()->revision();
        auto job=std::shared_ptr<void>(named_write_new(model.get(),index,view.history,
                                      view.dirty||normalize||overwrite||!target.isEmpty()),named_write_free);
        if(!job){notify("Unable to capture save revision");if(done)done(false);return;}
        if(!target.isEmpty()){
            destinations.insert(target);
            named_write_target(job.get(),target.toUtf8().constData(),stamp.constData());
        }
        namedWrites.insert(editor,false);
        const QPointer<Editor> owner(editor);
        QProgressDialog *progress=nullptr;
        if(!done){
            progress=new QProgressDialog(tr("Saving %1…").arg(docs[index].name),{},0,0,this);
            progress->setCancelButton(nullptr);
            progress->setWindowModality(Qt::NonModal);
            progress->setAttribute(Qt::WA_ShowWithoutActivating);
            progress->show();
        }
        auto *watcher=new QFutureWatcher<void>(this);
        connect(watcher,&QFutureWatcher<void>::finished,this,[=]{
            watcher->deleteLater();
            if(progress){progress->hide();progress->deleteLater();}
            const bool repeat=namedWrites.take(editor);
            destinations.remove(target);
            bool success=false;
            auto finish=qScopeGuard([&]{if(done)done(success);});
            if(!owner||owner->retired())return;
            const int i=tabFor(editor);
            if(i<0)return;
            auto result=object(named_write_finish(job.get(),model.get(),i,editor->view().history));
            if(result.contains("error")){notify(result["error"].toString(),10000);return;}
            if(result["normalize"].toBool()||result["conflict"].toBool()){
                if(editor->document()->revision()!=revision||(done&&batchProgress&&batchProgress->wasCanceled())){
                    notify(tr("Save %1 again to confirm disk changes").arg(docs[i].name));return;
                }
                const bool conflict=result["conflict"].toBool();
                const auto answer=conflict?
                    QMessageBox::warning(this,"File changed",tr("%1 changed on disk or was removed. Overwrite it?").arg(docs[i].name),
                                         QMessageBox::Yes|QMessageBox::Cancel,QMessageBox::Cancel):
                    QMessageBox::question(this,"Mixed line endings",tr("Normalize mixed line endings in %1 to LF?").arg(docs[i].name),
                                          QMessageBox::Yes|QMessageBox::Cancel,QMessageBox::Cancel);
                if(answer==QMessageBox::Yes&&owner&&!owner->retired()&&editor->document()->revision()==revision){
                    finish.dismiss();
                    saveNamed(editor,true,conflict,closeAfter,target,stamp,done);
                }
                return;
            }
            success=true;
            if(!result["unchanged"].toBool()){
                docs[i].newline=result["newline"].toString();
                if(!target.isEmpty()){
                    docs[i].path=result["path"].toString();docs[i].name=result["name"].toString();
                    editor->highlight->path=docs[i].path;editor->highlight->refresh();
                }
                editor->acceptNamedWrite(result["clean"].toBool());
                updateUi();schedule();
            }
            if(editor->document()->isModified()&&repeat){
                finish.dismiss();saveNamed(editor,false,false,closeAfter,{}, {},done);
            }else if(current().editor==editor&&!editor->document()->isModified()&&closeAfter)closeDoc();
        });
        watcher->setFuture(QtConcurrent::run(filePool(),[job,normalize,overwrite,delay=fileTestDelay]{
            if(delay)QThread::msleep(delay);
            named_write_run(job.get(),normalize,overwrite);
        }));
    }
