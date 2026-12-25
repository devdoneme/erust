import { useEffect, useState } from 'react';
import { ProCard } from '@ant-design/pro-components';
import { ArrowLeftOutlined, ArrowRightOutlined, DeleteOutlined, PlusOutlined } from '@ant-design/icons';
import { App, Button, Image, Input, Popconfirm, Select, Space, Spin, Tag, Typography, Upload } from 'antd';
import { del, get, message as text, put } from '../api';
import { addPicture } from '../pictures';

interface Picture { id: number; product_id: number; url: string; label: string }

/** A product's pictures, in the order shoppers see them. Every change is saved at once. */
export default function Pictures({ product, variants }: { product: number; variants: { id?: number; sku: string }[] }) {
    const { message } = App.useApp();
    const [all, setAll] = useState<Picture[]>();
    const [adding, setAdding] = useState(0);
    const reload = () => get<Picture[]>(`v1/products/${product}/images`).then(setAll, (e) => message.error(text(e)));
    useEffect(() => { void reload(); }, [product]);

    const save = async (next: Picture[]) => {
        setAll(next);
        try {
            await put(`v1/products/${product}/images`, { images: next.map(({ id, product_id, label }) => ({ id, product_id, label })) });
        } catch (e) {
            message.error(text(e));
            await reload();
        }
    };
    const change = (id: number, part: Partial<Picture>) => save(all!.map((p) => (p.id === id ? { ...p, ...part } : p)));
    const move = (from: number, by: number) => {
        const next = [...all!];
        next.splice(from + by, 0, ...next.splice(from, 1));
        return save(next);
    };
    const add = async (files: File[]) => {
        setAdding(files.length);
        // One after another, so they stay in the order they were chosen.
        for (const file of files) {
            try {
                await addPicture(product, file);
            } catch (e) {
                message.error({ content: `${file.name}: ${text(e)}`, duration: 8 });
            }
            setAdding((n) => n - 1);
        }
        await reload();
    };
    const main = all?.find((p) => p.product_id === product)?.id ?? all?.[0]?.id;
    const others = variants.filter((v) => v.id && v.id !== product);

    return (
        <ProCard title="Hình ảnh" subTitle="JPEG, PNG, WebP hoặc GIF. Ảnh lớn được thu nhỏ còn 1600 px. Lưu ngay, không cần bấm Lưu sản phẩm" style={{ marginBottom: 16 }}>
            {!all ? <Spin /> : (
                <Space wrap align="start" size={16}>
                    <Image.PreviewGroup>
                        {all.map((p, n) => (
                            <div key={p.id} style={{ width: 168 }}>
                                <div style={{ position: 'relative' }}>
                                    <Image src={p.url} alt={p.label} width={168} height={168} style={{ objectFit: 'cover', borderRadius: 6 }} />
                                    {p.id === main && <Tag color="blue" style={{ position: 'absolute', left: 6, top: 6 }}>Ảnh chính</Tag>}
                                </div>
                                <Input size="small" defaultValue={p.label} placeholder="Mô tả ảnh" aria-label="Mô tả ảnh" maxLength={200} style={{ marginTop: 6 }}
                                    onBlur={(e) => { if (e.target.value !== p.label) void change(p.id, { label: e.target.value }); }} onPressEnter={(e) => { e.preventDefault(); e.currentTarget.blur(); }} />
                                {others.length > 0 && (
                                    <Select size="small" value={p.product_id} aria-label="Ảnh của" style={{ width: '100%', marginTop: 6 }} onChange={(product_id) => change(p.id, { product_id })}
                                        options={[{ value: product, label: 'Cả sản phẩm' }, ...others.map((v) => ({ value: v.id!, label: v.sku }))]} />
                                )}
                                <Space.Compact style={{ marginTop: 6 }}>
                                    <Button size="small" icon={<ArrowLeftOutlined />} aria-label="Chuyển lên trước" disabled={n === 0} onClick={() => move(n, -1)} />
                                    <Button size="small" icon={<ArrowRightOutlined />} aria-label="Chuyển ra sau" disabled={n === all.length - 1} onClick={() => move(n, 1)} />
                                    <Popconfirm title="Xóa ảnh này?" onConfirm={() => del(`v1/products/${product}/images/${p.id}`).then(reload, (e) => message.error(text(e)))}>
                                        <Button size="small" danger icon={<DeleteOutlined />} aria-label="Xóa ảnh" />
                                    </Popconfirm>
                                </Space.Compact>
                            </div>
                        ))}
                    </Image.PreviewGroup>
                    <Upload multiple accept="image/jpeg,image/png,image/webp,image/gif" showUploadList={false} disabled={adding > 0}
                        beforeUpload={(file, files) => { if (file === files[0]) void add(files); return false; }}>
                        <Button type="dashed" style={{ width: 168, height: 168 }} loading={adding > 0} icon={<PlusOutlined />}>{adding ? `Còn ${adding} ảnh` : 'Thêm ảnh'}</Button>
                    </Upload>
                    {all.length === 0 && <Typography.Text type="secondary">Chưa có ảnh nào.</Typography.Text>}
                </Space>
            )}
        </ProCard>
    );
}
